// TODO: Use crates

use std::{
  fs,
  os::fd::{AsRawFd, OwnedFd},
  sync::Arc,
  time::Duration,
};

use futures_util::StreamExt;
use slowshell_commons::power::{PowerCmd, PowerData, PowerProfile, SharedPowerState};
use tokio::io::unix::AsyncFd;
use zbus::{Connection, Proxy};

use crate::{lifecycle::ServiceSlot, util};

pub(crate) struct GlobalPower {
  shared: SharedPowerState,
  slot: ServiceSlot<PowerCmd>,
}

static GLOBAL: std::sync::OnceLock<GlobalPower> = std::sync::OnceLock::new();

fn global() -> &'static GlobalPower {
  use slowshell_commons::power::PowerState;
  use std::sync::{Arc, Mutex, atomic::AtomicU64};

  GLOBAL.get_or_init(|| {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();

    GlobalPower {
      shared: Arc::new(PowerState {
        data: Mutex::new(Default::default()),
        revision: AtomicU64::new(0),
        cmd_tx,
      }),
      slot: ServiceSlot::new(cmd_rx),
    }
  })
}

pub fn shared() -> SharedPowerState {
  global().shared.clone()
}

pub fn ensure(store: &mut slowshell_core::Store) -> SharedPowerState {
  let global = global();
  store.insert(global.shared.clone());

  if let Some(cmd_rx) = global.slot.take() {
    let notify = crate::lifecycle::watch_notify(store, slowshell_commons::power::POWER_CHANGED);
    run(global.shared.clone(), cmd_rx, notify);
  }

  global.shared.clone()
}

pub fn running() -> bool {
  global().slot.running()
}

pub fn run(
  shared: SharedPowerState,
  mut cmd_rx: tokio::sync::mpsc::UnboundedReceiver<PowerCmd>,
  notify: Option<OwnedFd>,
) {
  crate::shared_runtime().spawn(async move {
    loop {
      match power_loop(&shared, &mut cmd_rx, &notify).await {
        Ok(()) => break,
        Err(e) => {
          eprintln!("[power] service loop error: {e}");
          tokio::time::sleep(Duration::from_millis(2000)).await;
        }
      }
    }
  });
}

async fn properties_stream(
  conn: &zbus::Connection,
  path: &str,
  interface: &str,
) -> Option<zbus::MessageStream> {
  let rule = zbus::MatchRule::builder()
    .msg_type(zbus::message::Type::Signal)
    .interface("org.freedesktop.DBus.Properties")
    .ok()?
    .member("PropertiesChanged")
    .ok()?
    .path(path)
    .ok()?
    .add_arg(interface)
    .ok()?
    .build();

  zbus::MessageStream::for_match_rule(rule, conn, Some(16))
    .await
    .ok()
}

async fn power_loop(
  shared: &SharedPowerState,
  cmd_rx: &mut tokio::sync::mpsc::UnboundedReceiver<PowerCmd>,
  notify: &Option<OwnedFd>,
) -> miette::Result<()> {
  let system_conn = Connection::system().await.ok();

  let upower_proxy = if let Some(ref conn) = system_conn {
    Proxy::new(
      conn,
      "org.freedesktop.UPower",
      "/org/freedesktop/UPower",
      "org.freedesktop.UPower",
    )
    .await
    .ok()
  } else {
    None
  };

  let battery_path = if let Some(ref proxy) = upower_proxy {
    find_battery_device_path(proxy).await
  } else {
    None
  };

  let battery_proxy =
    if let (Some(conn), Some(path)) = (system_conn.as_ref(), battery_path.as_ref()) {
      Proxy::new(
        conn,
        "org.freedesktop.UPower",
        path.as_str(),
        "org.freedesktop.UPower.Device",
      )
      .await
      .ok()
    } else {
      None
    };

  let power_profiles_proxy = if let Some(ref conn) = system_conn {
    Proxy::new(
      conn,
      "net.hadess.PowerProfiles",
      "/net/hadess/PowerProfiles",
      "net.hadess.PowerProfiles",
    )
    .await
    .ok()
  } else {
    None
  };

  let mut battery_stream = match (system_conn.as_ref(), battery_path.as_ref()) {
    (Some(conn), Some(path)) => {
      properties_stream(conn, path.as_str(), "org.freedesktop.UPower.Device").await
    }
    _ => None,
  };

  let mut profiles_stream = match system_conn.as_ref() {
    Some(conn) => {
      properties_stream(
        conn,
        "/net/hadess/PowerProfiles",
        "net.hadess.PowerProfiles",
      )
      .await
    }
    None => None,
  };

  refresh_all(
    shared,
    battery_proxy.as_ref(),
    power_profiles_proxy.as_ref(),
  )
  .await;
  bump(shared, notify);

  let mut uevent = uevent_socket();

  let mut poll = tokio::time::interval_at(
    tokio::time::Instant::now() + Duration::from_secs(60),
    Duration::from_secs(60),
  );

  // let mut brightness_poll = tokio::time::interval_at(
  //   tokio::time::Instant::now() + Duration::from_secs(60),
  //   Duration::from_secs(60),
  // );

  loop {
    tokio::select! {
      Some(_) = async {
        if let Some(ref mut s) = battery_stream {
          s.next().await
        } else {
          futures_util::future::pending().await
        }
      } => {
        if refresh_all(shared, battery_proxy.as_ref(), power_profiles_proxy.as_ref()).await {
          bump(shared, notify);
        }
      }

      Some(_) = async {
        if let Some(ref mut s) = profiles_stream {
          s.next().await
        } else {
          futures_util::future::pending().await
        }
      } => {
        if refresh_all(shared, battery_proxy.as_ref(), power_profiles_proxy.as_ref()).await {
          bump(shared, notify);
        }
      }

      ready = async {
        match uevent.as_ref() {
          Some(fd) => fd.readable().await,
          None => futures_util::future::pending().await,
        }
      } => {
        match ready {
          Ok(mut guard) => {
            guard.clear_ready();
            drop(guard);
            if let Some(fd) = uevent.as_ref()
              && drain_uevents(fd)
              && refresh_brightness_shared_async(shared).await
            {
              bump(shared, notify);
            }
          }
          Err(e) => {
            eprintln!("[power] netlink uevent error, disabling listener: {e}");
            uevent = None;
          }
        }
      }

      // _ = brightness_poll.tick() => {
      //   if sysfs_backlight_dir().is_some() && refresh_brightness_shared(shared) {
      //     bump(shared, notify);
      //   }
      // }

      _ = poll.tick() => {
        if refresh_all(shared, battery_proxy.as_ref(), power_profiles_proxy.as_ref()).await {
          bump(shared, notify);
        }
      }

      cmd = cmd_rx.recv() => {
        let Some(cmd) = cmd else { break; };
        handle_cmd(cmd, power_profiles_proxy.as_ref()).await;
        refresh_all(shared, battery_proxy.as_ref(), power_profiles_proxy.as_ref()).await;
        bump(shared, notify);
      }
    }
  }

  Ok(())
}

fn bump(shared: &SharedPowerState, notify: &Option<OwnedFd>) {
  shared.bump();
  if let Some(fd) = notify {
    util::notify_signal(fd);
  }
}

fn uevent_socket() -> Option<AsyncFd<OwnedFd>> {
  use nix::sys::socket::{AddressFamily, NetlinkAddr, SockFlag, SockProtocol, SockType};

  let fd = nix::sys::socket::socket(
    AddressFamily::Netlink,
    SockType::Datagram,
    SockFlag::SOCK_NONBLOCK | SockFlag::SOCK_CLOEXEC,
    SockProtocol::NetlinkKObjectUEvent,
  )
  .ok()?;

  nix::sys::socket::bind(fd.as_raw_fd(), &NetlinkAddr::new(0, 1)).ok()?;
  AsyncFd::new(fd).ok()
}

fn uevent_subsystem(buf: &[u8]) -> Option<&str> {
  buf
    .split(|b| *b == 0)
    .find_map(|field| field.strip_prefix(b"SUBSYSTEM="))
    .and_then(|value| std::str::from_utf8(value).ok())
}

fn drain_uevents(fd: &AsyncFd<OwnedFd>) -> bool {
  use nix::errno::Errno;
  use nix::sys::socket::NetlinkAddr;

  let mut backlight = false;
  let mut buf = [0u8; 4096];

  loop {
    match nix::sys::socket::recvfrom::<NetlinkAddr>(fd.get_ref().as_raw_fd(), &mut buf) {
      Ok((n, src)) => {
        if src.map(|a| a.pid()).unwrap_or(1) != 0 {
          continue;
        }
        if uevent_subsystem(&buf[..n]) == Some("backlight") {
          backlight = true;
        }
      }
      Err(Errno::EINTR) => continue,
      Err(Errno::ENOBUFS) => {
        backlight = true;
        continue;
      }
      Err(Errno::EAGAIN) => break,
      Err(_) => break,
    }
  }

  backlight
}

async fn find_battery_device_path(upower: &Proxy<'_>) -> Option<String> {
  let conn = upower.connection();
  if let Ok(reply) = upower.call_method("EnumerateDevices", &()).await
    && let Ok(devices) = reply
      .body()
      .deserialize::<Vec<zbus::zvariant::OwnedObjectPath>>()
  {
    for dev in devices {
      let path_str = dev.as_str();
      let Ok(dev_proxy) = Proxy::new(
        conn,
        "org.freedesktop.UPower",
        path_str,
        "org.freedesktop.UPower.Device",
      )
      .await
      else {
        continue;
      };
      let dev_type = dev_proxy.get_property::<u32>("Type").await.unwrap_or(0);
      let power_supply = dev_proxy
        .get_property::<bool>("PowerSupply")
        .await
        .unwrap_or(false);
      let is_present = dev_proxy
        .get_property::<bool>("IsPresent")
        .await
        .unwrap_or(false);
      if dev_type == 2 && power_supply && is_present {
        return Some(path_str.to_string());
      }
    }
  }

  if let Ok(reply) = upower.call_method("GetDisplayDevice", &()).await
    && let Ok(display_dev) = reply
      .body()
      .deserialize::<zbus::zvariant::OwnedObjectPath>()
  {
    let path_str = display_dev.as_str();
    if let Ok(dev_proxy) = Proxy::new(
      conn,
      "org.freedesktop.UPower",
      path_str,
      "org.freedesktop.UPower.Device",
    )
    .await
    {
      let dev_type = dev_proxy.get_property::<u32>("Type").await.unwrap_or(0);
      let power_supply = dev_proxy
        .get_property::<bool>("PowerSupply")
        .await
        .unwrap_or(false);
      let is_present = dev_proxy
        .get_property::<bool>("IsPresent")
        .await
        .unwrap_or(false);
      if dev_type == 2 && power_supply && is_present {
        return Some(path_str.to_string());
      }
    }
  }

  None
}

async fn handle_cmd(cmd: PowerCmd, profiles_proxy: Option<&Proxy<'_>>) {
  // TODO: don't do commands
  match cmd {
    PowerCmd::SetProfile(profile) => {
      let profile_str = profile.as_str().to_string();
      let mut done = false;
      if let Some(pp) = profiles_proxy {
        if pp
          .set_property("ActiveProfile", profile_str.as_str())
          .await
          .is_ok()
        {
          done = true;
        }
      }
      if !done {
        let _ = tokio::task::spawn_blocking(move || {
          let _ = std::process::Command::new("powerprofilesctl")
            .args(["set", &profile_str])
            .status();
        })
        .await;
      }
    }
    PowerCmd::SetBrightness(pct) => {
      let pct_clamped = pct.clamp(1, 100);
      let _ = tokio::task::spawn_blocking(move || {
        let _ = std::process::Command::new("brightnessctl")
          .args(["set", &format!("{pct_clamped}%")])
          .status();
      })
      .await;
    }
    PowerCmd::StepBrightness(delta) => {
      let _ = tokio::task::spawn_blocking(move || {
        let mut probe = PowerData::default();
        if !refresh_brightness(&mut probe) {
          return;
        }
        let new_pct = (probe.brightness_percent as i32 + delta).clamp(1, 100) as u8;
        let _ = std::process::Command::new("brightnessctl")
          .args(["set", &format!("{new_pct}%")])
          .status();
      })
      .await;
    }
    PowerCmd::Refresh => {}
  }
}

async fn refresh_all(
  shared: &SharedPowerState,
  battery_proxy: Option<&Proxy<'_>>,
  profiles_proxy: Option<&Proxy<'_>>,
) -> bool {
  let mut new_data = PowerData::default();

  let mut upower_ok = false;
  if let Some(bp) = battery_proxy {
    let is_present = bp.get_property::<bool>("IsPresent").await.unwrap_or(false);
    let dev_type = bp.get_property::<u32>("Type").await.unwrap_or(0);
    let power_supply = bp.get_property::<bool>("PowerSupply").await.unwrap_or(false);

    if is_present && dev_type == 2 && power_supply {
      if let Ok(pct) = bp.get_property::<f64>("Percentage").await {
        new_data.percent = Some(pct.round().clamp(0.0, 100.0) as u8);
        upower_ok = true;
      }

      if let Ok(state_code) = bp.get_property::<u32>("State").await {
        new_data.charging = state_code == 1;
        new_data.status = match state_code {
          1 => "Charging".to_string(),
          2 => "Discharging".to_string(),
          3 => "Empty".to_string(),
          4 => "Fully charged".to_string(),
          5 => "Pending charge".to_string(),
          6 => "Pending discharge".to_string(),
          _ => "Unknown".to_string(),
        };
      }

      if let Ok(energy) = bp.get_property::<f64>("Energy").await {
        new_data.energy_now_wh = Some(energy as f32);
      }
      let energy_full = bp.get_property::<f64>("EnergyFull").await.ok();
      if let Some(ef) = energy_full {
        new_data.energy_full_wh = Some(ef as f32);
      }
      if let (Some(energy_full), Ok(energy_full_design)) = (
        energy_full,
        bp.get_property::<f64>("EnergyFullDesign").await,
      ) {
        if energy_full_design > 0.0 {
          new_data.health = Some(
            ((energy_full / energy_full_design) * 100.0)
              .round()
              .clamp(0.0, 100.0) as u8,
          );
        }
      }
      if let Ok(rate) = bp.get_property::<f64>("EnergyRate").await {
        new_data.power_w = Some(rate as f32);
      }

      let time_to_empty = bp.get_property::<i64>("TimeToEmpty").await.unwrap_or(0);
      let time_to_full = bp.get_property::<i64>("TimeToFull").await.unwrap_or(0);

      if new_data.charging && time_to_full > 0 {
        let mins = (time_to_full / 60) as u32;
        let h = mins / 60;
        let m = mins % 60;
        new_data.time_remaining = Some(format!("{h}h {m}m until full"));
      } else if !new_data.charging && time_to_empty > 0 && new_data.status == "Discharging" {
        let mins = (time_to_empty / 60) as u32;
        let h = mins / 60;
        let m = mins % 60;
        new_data.time_remaining = Some(format!("{h}h {m}m remaining"));
      }
    }
  }

  let need_sysfs = !upower_ok;
  let need_profiles_cli = if let Some(pp) = profiles_proxy {
    let mut profiles_ok = false;
    if let Ok(active_str) = pp.get_property::<String>("ActiveProfile").await {
      new_data.active_profile = Some(PowerProfile::from_str(&active_str));
      profiles_ok = true;
    }

    if let Ok(profiles_val) = pp
      .get_property::<Vec<std::collections::HashMap<String, zbus::zvariant::OwnedValue>>>(
        "Profiles",
      )
      .await
    {
      let mut profiles = Vec::new();
      for map in profiles_val {
        if let Some(p_val) = map.get("Profile") {
          if let Ok(name) = <&str>::try_from(p_val) {
            let prof = PowerProfile::from_str(name);
            if !profiles.contains(&prof) {
              profiles.push(prof);
            }
          }
        }
      }
      if !profiles.is_empty() {
        new_data.available_profiles = profiles;
        profiles_ok = true;
      }
    }
    !profiles_ok
  } else {
    true
  };

  new_data = tokio::task::spawn_blocking(move || {
    if need_sysfs {
      refresh_battery_sysfs(&mut new_data);
    }
    refresh_brightness(&mut new_data);
    if need_profiles_cli {
      refresh_profiles_cli(&mut new_data);
    }
    new_data
  })
  .await
  .unwrap_or_default();

  let mut lock = shared.data.lock().unwrap();
  let changed = lock.percent != new_data.percent
    || lock.charging != new_data.charging
    || lock.status != new_data.status
    || lock.brightness_percent != new_data.brightness_percent
    || lock.active_profile != new_data.active_profile
    || lock.time_remaining != new_data.time_remaining
    || lock.power_w != new_data.power_w;

  *lock = Arc::new(new_data);
  changed
}

fn refresh_battery_sysfs(data: &mut PowerData) {
  let Some(base) = fs::read_dir("/sys/class/power_supply")
    .ok()
    .and_then(|mut entries| {
      entries.find_map(|entry| {
        let name = entry.ok()?.file_name().to_string_lossy().into_owned();
        if name.starts_with("BAT") {
          Some(name)
        } else {
          None
        }
      })
    })
  else {
    return;
  };

  let dir = format!("/sys/class/power_supply/{base}");
  let read_trimmed = |file: &str| {
    fs::read_to_string(format!("{dir}/{file}"))
      .ok()
      .map(|s| s.trim().to_string())
  };
  let read_i64 = |file: &str| read_trimmed(file).and_then(|s| s.parse::<i64>().ok());

  data.percent = read_i64("capacity").map(|v| v.clamp(0, 100) as u8);
  let status_str = read_trimmed("status").unwrap_or_else(|| "Unknown".into());
  data.charging = status_str == "Charging";
  data.status = status_str;

  let voltage_uv = read_i64("voltage_now")
    .or_else(|| read_i64("voltage_min_design"))
    .map(i64::unsigned_abs)
    .filter(|&v| v > 0);

  let energy_now_uwh = read_i64("energy_now").map(i64::unsigned_abs);
  let energy_full_uwh = read_i64("energy_full").map(i64::unsigned_abs);
  let energy_full_design_uwh = read_i64("energy_full_design").map(i64::unsigned_abs);

  let charge_now_uah = read_i64("charge_now").map(i64::unsigned_abs);
  let charge_full_uah = read_i64("charge_full").map(i64::unsigned_abs);
  let charge_full_design_uah = read_i64("charge_full_design").map(i64::unsigned_abs);

  let to_wh = |uwh: Option<u64>, uah: Option<u64>| -> Option<f32> {
    if let Some(e) = uwh {
      Some((e as f64 / 1_000_000.0) as f32)
    } else if let (Some(c), Some(v)) = (uah, voltage_uv) {
      Some(((c as f64 * v as f64) / 1_000_000_000_000.0) as f32)
    } else {
      None
    }
  };

  data.energy_now_wh = to_wh(energy_now_uwh, charge_now_uah);
  data.energy_full_wh = to_wh(energy_full_uwh, charge_full_uah);

  if let (Some(ef), Some(efd)) = (
    energy_full_uwh.or(charge_full_uah),
    energy_full_design_uwh.or(charge_full_design_uah),
  ) && efd > 0
  {
    data.health = Some(((ef as f64 / efd as f64) * 100.0).round().clamp(0.0, 100.0) as u8);
  }

  data.power_w = if let Some(pw) = read_i64("power_now").map(i64::unsigned_abs) {
    Some((pw as f64 / 1_000_000.0) as f32)
  } else if let (Some(curr), Some(v)) = (read_i64("current_now").map(i64::unsigned_abs), voltage_uv)
  {
    Some(((curr as f64 * v as f64) / 1_000_000_000_000.0) as f32)
  } else {
    None
  };
}

fn sysfs_backlight_dir() -> Option<(String, String)> {
  fs::read_dir("/sys/class/backlight")
    .ok()
    .and_then(|mut entries| {
      entries.find_map(|e| {
        e.ok()
          .map(|entry| entry.file_name().to_string_lossy().into_owned())
      })
    })
    .map(|bl| {
      let dir = format!("/sys/class/backlight/{bl}");
      (bl, dir)
    })
}

async fn refresh_brightness_shared_async(shared: &SharedPowerState) -> bool {
  let mut new_data = shared.data.lock().unwrap().as_ref().clone();
  let new_data = tokio::task::spawn_blocking(move || {
    refresh_brightness(&mut new_data);
    new_data
  })
  .await
  .unwrap_or_else(|_| shared.data.lock().unwrap().as_ref().clone());

  let mut lock = shared.data.lock().unwrap();
  let changed = lock.brightness_percent != new_data.brightness_percent
    || lock.brightness_current != new_data.brightness_current
    || lock.brightness_max != new_data.brightness_max
    || lock.device_name != new_data.device_name;
  if changed {
    *lock = Arc::new(new_data);
  }
  changed
}

fn refresh_brightness(data: &mut PowerData) -> bool {
  if let Some((bl, dir)) = sysfs_backlight_dir() {
    let Some(cur) = fs::read_to_string(format!("{dir}/brightness"))
      .ok()
      .and_then(|s| s.trim().parse::<u32>().ok())
    else {
      return false;
    };
    let Some(max) = fs::read_to_string(format!("{dir}/max_brightness"))
      .ok()
      .and_then(|s| s.trim().parse::<u32>().ok())
      .filter(|&m| m > 0)
    else {
      return false;
    };

    data.device_name = bl;
    data.brightness_current = cur;
    data.brightness_max = max;
    data.brightness_percent = ((cur as f32 / max as f32) * 100.0)
      .round()
      .clamp(0.0, 100.0) as u8;
    return true;
  } else if let Ok(output) = std::process::Command::new("brightnessctl")
    .args(["-m", "info"])
    .output()
    && let Ok(stdout) = String::from_utf8(output.stdout)
  {
    let parts: Vec<&str> = stdout.trim().split(',').collect();
    if parts.len() >= 5 {
      data.device_name = parts[0].to_string();
      data.brightness_current = parts[2].parse().unwrap_or(0);
      data.brightness_percent = parts[3].trim_end_matches('%').parse().unwrap_or(0);
      data.brightness_max = parts[4].parse().unwrap_or(1);
      return true;
    }
  }
  false
}

fn refresh_profiles_cli(data: &mut PowerData) {
  if let Ok(output) = std::process::Command::new("powerprofilesctl")
    .arg("list")
    .output()
    && let Ok(stdout) = String::from_utf8(output.stdout)
  {
    let mut profiles = Vec::new();
    let mut active = None;

    for line in stdout.lines() {
      let trimmed = line.trim();
      if let Some(rest) = trimmed.strip_suffix(':') {
        let is_active = trimmed.starts_with('*');
        let name = rest.trim_start_matches('*').trim();
        if !name.is_empty() && !name.contains(char::is_whitespace) {
          let p = PowerProfile::from_str(name);
          if is_active {
            active = Some(p.clone());
          }
          if !profiles.contains(&p) {
            profiles.push(p);
          }
        }
      }
    }

    data.available_profiles = profiles;
    data.active_profile = active;
  }
}
