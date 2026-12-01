use std::{
  any::TypeId,
  collections::HashMap,
  sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
  },
};

use iced::{
  Element, Length,
  widget::{container, image},
};
use iced_exwlshell::reexport::{
  Anchor, BlurOption, KeyboardInteractivity, Layer, LayerSize, NewLayerShellSettings, OutputOption,
};
use slowshell_config::{Config, ConfigParser};
use slowshell_core::{
  Store,
  listeners::{FdHandle, ListenerAction},
};
use slowshell_desktop::{
  DesktopItem, EventFilter, ItemEffect, ItemMessage, MonitorScope, UpdateWhen, Visibility,
};

type SharedCache = Arc<Mutex<HashMap<String, image::Handle>>>;

struct PendingLoad(Arc<AtomicUsize>);

impl Drop for PendingLoad {
  fn drop(&mut self) {
    self.0.fetch_sub(1, Ordering::SeqCst);
  }
}

pub struct Wallpaper {
  file: Option<String>,
  paths: HashMap<String, String>,
  cache: SharedCache,
  pending: Arc<AtomicUsize>,
  active: bool,
}

impl Wallpaper {
  pub fn new(config: &WallpaperConfig) -> Self {
    let max_w = config.max_width.unwrap_or(1920).max(1);
    let max_h = config.max_height.unwrap_or(1080).max(1);

    let mut unique_paths = Vec::new();
    if let Some(file) = &config.file {
      unique_paths.push(file.clone());
    }
    if let Some(paths) = &config.paths {
      for path in paths.values() {
        if !unique_paths.contains(path) {
          unique_paths.push(path.clone());
        }
      }
    }

    let cache: SharedCache = Arc::new(Mutex::new(HashMap::new()));
    let pending = Arc::new(AtomicUsize::new(unique_paths.len()));

    for path in unique_paths {
      let thread_cache = Arc::clone(&cache);
      let thread_pending = Arc::clone(&pending);
      let spawned = std::thread::Builder::new()
        .name("slowshell-wallpaper".into())
        .spawn(move || {
          let _pending = PendingLoad(thread_pending);
          if let Some(handle) = load_optimized_handle(&path, max_w, max_h) {
            thread_cache
              .lock()
              .unwrap_or_else(|e| e.into_inner())
              .insert(path, handle);
          }
        });

      if spawned.is_err() {
        pending.fetch_sub(1, Ordering::SeqCst);
      }
    }

    Self {
      file: config.file.clone(),
      paths: config.paths.clone().unwrap_or_default(),
      cache,
      pending,
      active: true,
    }
  }

  fn clear(&mut self) {
    self.file = None;
    self.paths.clear();
    self
      .cache
      .lock()
      .unwrap_or_else(|e| e.into_inner())
      .clear();
    self.pending.store(0, Ordering::SeqCst);
    self.active = false;
  }

  fn is_loading(&self) -> bool {
    self.pending.load(Ordering::SeqCst) > 0
  }

  fn events(&self) -> Vec<EventFilter> {
    let mut events = vec![EventFilter::Named("config.reload".into())];
    if self.is_loading() {
      events.push(EventFilter::Frame);
    }
    events
  }
}

fn load_optimized_handle(path: &str, max_width: u32, max_height: u32) -> Option<image::Handle> {
  let img = match ::image::open(path) {
    Ok(i) => i,
    Err(e) => {
      eprintln!("[wallpaper] failed to open image '{path}': {e}");
      return None;
    }
  };

  let (w, h) = (img.width(), img.height());
  if w == 0 || h == 0 || max_width == 0 || max_height == 0 {
    return None;
  }

  let final_img = if w > max_width || h > max_height {
    img.resize(
      max_width,
      max_height,
      ::image::imageops::FilterType::Triangle,
    )
  } else {
    img
  };

  let rgba = final_img.to_rgba8();
  Some(image::Handle::from_rgba(
    rgba.width(),
    rgba.height(),
    rgba.into_raw(),
  ))
}

fn spawn_reaped_command(mut cmd: std::process::Command, label: &'static str) {
  cmd
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null());

  let spawned = std::thread::Builder::new()
    .name("slowshell-wallpaper-cmd".into())
    .spawn(move || {
      if let Err(e) = cmd.status() {
        eprintln!("[wallpaper] failed to run {label}: {e}");
      }
    });

  if let Err(e) = spawned {
    eprintln!("[wallpaper] failed to spawn worker for {label}: {e}");
  }
}

fn parse_shell_args(input: &str) -> Vec<String> {
  let mut args = Vec::new();
  let mut current = String::new();
  let mut in_token = false;
  let mut quote: Option<char> = None;
  let mut chars = input.chars().peekable();

  while let Some(c) = chars.next() {
    match quote {
      Some('\'') => {
        if c == '\'' {
          quote = None;
        } else {
          current.push(c);
        }
      }
      Some('"') => match c {
        '"' => quote = None,
        '\\' => match chars.peek().copied() {
          Some(next @ ('"' | '\\')) => {
            chars.next();
            current.push(next);
          }
          _ => current.push(c),
        },
        _ => current.push(c),
      },
      Some(_) => {}
      None => match c {
        c if c.is_whitespace() => {
          if in_token {
            args.push(std::mem::take(&mut current));
            in_token = false;
          }
        }
        '\'' | '"' => {
          quote = Some(c);
          in_token = true;
        }
        '\\' => {
          if let Some(next) = chars.next() {
            current.push(next);
            in_token = true;
          }
        }
        _ => {
          current.push(c);
          in_token = true;
        }
      },
    }
  }

  if in_token {
    args.push(current);
  }

  args
}

fn spawn_custom_template(template: &str, path: &str, out: &str) {
  let parts: Vec<String> = parse_shell_args(template)
    .into_iter()
    .map(|tok| {
      tok
        .replace("$PATH", path)
        .replace("$FILE", path)
        .replace("$OUTPUT", out)
        .replace("$MONITOR", out)
    })
    .collect();

  if let Some((prog, args)) = parts.split_first()
    && !prog.is_empty()
  {
    let mut cmd = std::process::Command::new(prog);
    cmd.args(args);
    spawn_reaped_command(cmd, "custom");
  }
}

fn spawn_external_daemon(conf: &WallpaperConfig) {
  let backend = conf.backend.as_deref().unwrap_or("slowshell");
  match backend {
    "swaybg" => spawn_swaybg(conf),
    "swww" | "sww" => {
      if let Some(paths) = &conf.paths {
        for (out, path) in paths {
          let mut cmd = std::process::Command::new("swww");
          cmd.args(["img", "-o", out, path]);
          spawn_reaped_command(cmd, "swww");
        }
      } else if let Some(file) = &conf.file {
        let mut cmd = std::process::Command::new("swww");
        cmd.args(["img", file]);
        spawn_reaped_command(cmd, "swww");
      }
    }
    "hyprpaper" => {
      let mut ops: Vec<(String, String)> = Vec::new();
      if let Some(file) = &conf.file {
        ops.push((file.clone(), format!(",{file}")));
      }
      if let Some(paths) = &conf.paths {
        for (out, path) in paths {
          ops.push((path.clone(), format!("{out},{path}")));
        }
      }
      if !ops.is_empty() {
        let _ = std::thread::Builder::new()
          .name("slowshell-hyprpaper".into())
          .spawn(move || {
            for (preload_path, target) in ops {
              if let Err(e) = std::process::Command::new("hyprctl")
                .args(["hyprpaper", "preload", &preload_path])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
              {
                eprintln!("[wallpaper] failed to run hyprpaper preload: {e}");
              }
              if let Err(e) = std::process::Command::new("hyprctl")
                .args(["hyprpaper", "wallpaper", &target])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
              {
                eprintln!("[wallpaper] failed to run hyprpaper wallpaper: {e}");
              }
            }
          });
      }
    }
    "custom" => {
      if let Some(template) = &conf.spawn_args {
        if let Some(paths) = &conf.paths {
          for (out, path) in paths {
            spawn_custom_template(template, path, out);
          }
        } else if let Some(file) = &conf.file {
          spawn_custom_template(template, file, "");
        }
      }
    }
    _ => {}
  }
}

fn spawn_signature(conf: &WallpaperConfig) -> String {
  let mut signature = String::new();
  signature.push_str(conf.backend.as_deref().unwrap_or("slowshell"));

  if let Some(file) = &conf.file {
    signature.push('\0');
    signature.push_str(file);
  }
  if let Some(paths) = &conf.paths {
    let mut entries: Vec<(&String, &String)> = paths.iter().collect();
    entries.sort();
    for (output, path) in entries {
      signature.push('\0');
      signature.push_str(output);
      signature.push('=');
      signature.push_str(path);
    }
  }
  if let Some(args) = &conf.spawn_args {
    signature.push('\0');
    signature.push_str(args);
  }

  signature.replace('\n', " ")
}

fn wallpaper_pid_path_from(runtime_dir: Option<&str>) -> std::path::PathBuf {
  runtime_dir
    .map(str::trim)
    .filter(|dir| !dir.is_empty())
    .map(|dir| std::path::PathBuf::from(dir).join("slowshell-wallpaper.pid"))
    .unwrap_or_else(|| std::path::PathBuf::from("/tmp/slowshell-wallpaper.pid"))
}

fn wallpaper_pid_path() -> std::path::PathBuf {
  wallpaper_pid_path_from(std::env::var("XDG_RUNTIME_DIR").ok().as_deref())
}

fn read_wallpaper_pidfile(path: &std::path::Path) -> Option<(String, u32)> {
  let content = std::fs::read_to_string(path).ok()?;
  let mut lines = content.lines();
  let signature = lines.next()?.to_string();
  let pid = lines.next()?.trim().parse().ok()?;
  Some((signature, pid))
}

fn is_zombie_stat(stat: &str) -> bool {
  let Some(after_comm) = stat.rfind(')').and_then(|idx| stat.get(idx + 1..)) else {
    return false;
  };
  matches!(after_comm.split_whitespace().next(), Some("Z" | "X"))
}

fn process_alive(pid: u32) -> bool {
  if pid <= 1 || pid > i32::MAX as u32 {
    return false;
  }
  if unsafe { libc::kill(pid as libc::pid_t, 0) != 0 } {
    return false;
  }
  if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat"))
    && is_zombie_stat(&stat)
  {
    return false;
  }
  true
}

fn process_name(pid: u32) -> Option<String> {
  std::fs::read_to_string(format!("/proc/{pid}/comm"))
    .ok()
    .map(|name| name.trim().to_string())
}

fn spawn_swaybg(conf: &WallpaperConfig) {
  let has_targets = conf.file.is_some() || conf.paths.as_ref().is_some_and(|p| !p.is_empty());
  let signature = spawn_signature(conf);
  let pid_path = wallpaper_pid_path();

  if let Some((old_signature, pid)) = read_wallpaper_pidfile(&pid_path)
    && process_alive(pid)
    && process_name(pid).as_deref() == Some("swaybg")
  {
    if has_targets && old_signature == signature {
      return;
    }

    unsafe {
      libc::kill(pid as libc::pid_t, libc::SIGTERM);
    }
    if !has_targets {
      let _ = std::fs::remove_file(&pid_path);
    }
  }

  if !has_targets {
    return;
  }

  let mut cmd = std::process::Command::new("swaybg");
  if let Some(paths) = &conf.paths {
    for (out, path) in paths {
      cmd.args(["-o", out, "-i", path, "-m", "fill"]);
    }
  }
  if let Some(file) = &conf.file {
    cmd.args(["-i", file, "-m", "fill"]);
  }

  match cmd
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null())
    .spawn()
  {
    Ok(mut child) => {
      let _ = std::fs::write(&pid_path, format!("{signature}\n{}\n", child.id()));
      let _ = std::thread::Builder::new()
        .name("slowshell-swaybg-reap".into())
        .spawn(move || {
          let _ = child.wait();
        });
    }
    Err(e) => eprintln!("[wallpaper] failed to spawn swaybg: {e}"),
  }
}

impl DesktopItem for Wallpaper {
  fn id(&self) -> &str {
    "wallpaper"
  }

  fn layer(&self, _: &Config, monitor: &str) -> NewLayerShellSettings {
    NewLayerShellSettings {
      layer: Layer::Background,
      anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
      exclusive_zone: Some(-1),
      size: LayerSize::FILL,
      margin: Some((0, 0, 0, 0)),
      keyboard_interactivity: KeyboardInteractivity::None,
      events_transparent: true,
      namespace: Some("slowshell-wallpaper".into()),
      output_option: OutputOption::OutputName(monitor.to_string()),
      blur_option: BlurOption::None,
    }
  }

  fn visibility(&self) -> Visibility {
    if self.active {
      Visibility::Visible
    } else {
      Visibility::Toggleable(false)
    }
  }

  fn update_strategy(&self) -> UpdateWhen {
    UpdateWhen::OnDemand
  }

  fn monitor(&self, _: &Config) -> MonitorScope {
    MonitorScope::PerMonitor
  }

  fn init_events(&self) -> Vec<EventFilter> {
    self.events()
  }

  fn update(
    &mut self,
    config: &Config,
    _store: &mut Store,
    event: &ListenerAction,
  ) -> miette::Result<ItemEffect> {
    match event {
      ListenerAction::Named(n)
      | ListenerAction::Signal { name: n, .. }
      | ListenerAction::Timer { name: n, .. }
        if n.as_ref() == "config.reload" =>
      {
        if let Some(conf) = config.typed::<WallpaperConfig>() {
          let backend = conf.backend.as_deref().unwrap_or("slowshell");
          if backend != "slowshell" {
            self.clear();
            spawn_external_daemon(conf);
            return Ok(ItemEffect::ReallyHide);
          } else if conf.file.is_some() || conf.paths.is_some() {
            *self = Wallpaper::new(conf);
            return Ok(ItemEffect::ShowAndSubscribe(self.events()));
          } else {
            self.clear();
            return Ok(ItemEffect::ReallyHide);
          }
        } else {
          self.clear();
          return Ok(ItemEffect::ReallyHide);
        }
      }
      ListenerAction::Frame => {
        if self.is_loading() {
          return Ok(ItemEffect::None);
        }
        return Ok(ItemEffect::Subscribe(self.events()));
      }
      _ => {}
    }
    Ok(ItemEffect::None)
  }

  fn view<'a>(
    &'a self,
    config: &'a Config,
    _store: &'a Store,
    _id: iced_exwlshell::reexport::IcedId,
    monitor: &str,
  ) -> Element<'a, ItemMessage> {
    let fallback = config.palette().base;
    let path = self.paths.get(monitor).or(self.file.as_ref());
    let handle = path.and_then(|p| {
      self
        .cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(p)
        .cloned()
    });

    if let Some(handle) = handle {
      container(
        image(handle)
          .content_fit(iced::ContentFit::Cover)
          .width(Length::Fill)
          .height(Length::Fill),
      )
      .width(Length::Fill)
      .height(Length::Fill)
      .style(move |_theme: &iced::Theme| container::Style {
        background: Some(fallback.into()),
        ..Default::default()
      })
      .into()
    } else {
      container(iced::widget::Space::new())
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_theme: &iced::Theme| container::Style {
          background: Some(fallback.into()),
          ..Default::default()
        })
        .into()
    }
  }
}

#[derive(Clone, Default)]
pub struct WallpaperConfig {
  pub backend: Option<String>,
  pub file: Option<String>,
  pub paths: Option<HashMap<String, String>>,
  pub spawn_args: Option<String>,
  pub max_width: Option<u32>,
  pub max_height: Option<u32>,
}

slowshell_registry::register_resources!(
  config: Unknown(Box::new(ConfigParser {
    type_id: TypeId::of::<WallpaperConfig>(),
    de: |nodes| {
      let Some(node) = slowshell_config::find_node(nodes, "wallpaper") else {
        return Ok(None);
      };
      let paths = slowshell_config::child(node, "paths").map(|paths_node| {
        slowshell_config::node_children(paths_node)
          .into_iter()
          .map(|p| {
            (
              slowshell_config::node_name(p).to_string(),
              slowshell_config::str_arg(p, 0)
                .unwrap_or_default()
                .to_string(),
            )
          })
          .collect::<HashMap<_, _>>()
      });
      Ok(Some(Box::new(WallpaperConfig {
        backend: slowshell_config::child_str_owned(node, "backend"),
        file: slowshell_config::child_str_owned(node, "file"),
        paths,
        spawn_args: slowshell_config::child_str_owned(node, "spawn-args"),
        max_width: slowshell_config::child_i64(node, "max-width")
          .map(|v| v.clamp(1, i64::from(u32::MAX)) as u32),
        max_height: slowshell_config::child_i64(node, "max-height")
          .map(|v| v.clamp(1, i64::from(u32::MAX)) as u32),
      })))
    }
  })),
  app: Item(|config, store| {
    if let Some(conf) = config.typed::<WallpaperConfig>() {
      let backend = conf.backend.as_deref().unwrap_or("slowshell");
      if backend != "slowshell" {
        if store.borrow::<FdHandle>().is_some() {
          spawn_external_daemon(conf);
        }
        return Ok(vec![]);
      }

      if conf.file.is_some() || conf.paths.is_some() {
        return Ok(vec![Box::new(Wallpaper::new(conf)) as Box<dyn DesktopItem + Send>]);
      }
    }
    Ok(vec![])
  }),
);

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn parse_shell_args_handles_quotes_and_escapes() {
    assert_eq!(
      parse_shell_args("swaybg -o $OUTPUT -i \"$PATH\" --tag 'a b\\c' two\\ words \"\""),
      vec![
        "swaybg",
        "-o",
        "$OUTPUT",
        "-i",
        "$PATH",
        "--tag",
        "a b\\c",
        "two words",
        "",
      ]
    );
  }

  #[test]
  fn wallpaper_pid_path_ignores_empty_runtime_dir() {
    assert_eq!(
      wallpaper_pid_path_from(None),
      std::path::PathBuf::from("/tmp/slowshell-wallpaper.pid")
    );
    assert_eq!(
      wallpaper_pid_path_from(Some("")),
      std::path::PathBuf::from("/tmp/slowshell-wallpaper.pid")
    );
    assert_eq!(
      wallpaper_pid_path_from(Some("   ")),
      std::path::PathBuf::from("/tmp/slowshell-wallpaper.pid")
    );
    assert_eq!(
      wallpaper_pid_path_from(Some("/run/user/1000")),
      std::path::PathBuf::from("/run/user/1000/slowshell-wallpaper.pid")
    );
  }

  #[test]
  fn process_alive_rejects_pid_zero_and_one() {
    assert!(!process_alive(0));
    assert!(!process_alive(1));
  }

  #[test]
  fn is_zombie_stat_detects_zombie_processes() {
    assert!(is_zombie_stat("1234 (swaybg) Z 100 1234 100 0 -1"));
    assert!(is_zombie_stat("1234 (weird (name)) Z 100 1234"));
    assert!(is_zombie_stat("1234 (dead) X 100 1234"));
    assert!(!is_zombie_stat("1234 (swaybg) S 100 1234"));
  }
}
