use std::sync::atomic::Ordering;
#[cfg(feature = "tray")]
use std::sync::{Arc, Mutex};

use iced::{
  Alignment, Color, Element, Length,
  widget::{Space, container, row, svg},
};
#[cfg(feature = "power")]
use slowshell_commons::power::{SharedPowerState, battery_icon, brightness_icon};
#[cfg(feature = "tray")]
use slowshell_commons::tray::{TrayCmd, TrayItem};
use slowshell_commons::{
  audio::SharedAudioState,
  bluetooth::SharedBluetoothState,
  desktop::DesktopEntries,
  network::{SharedNetworkState, signal_icon},
  notch::NotchStatus,
  system::shared as system_shared,
};
#[cfg(feature = "audio")]
use slowshell_commons::audio::volume_icon;
use slowshell_compositor::CompositorStore;
use slowshell_config::Config;
use slowshell_core::{Store, listeners::ListenerAction, message::ItemMessage};
#[cfg(feature = "tray")]
use slowshell_core::types::ToUstr;
use slowshell_widgets::Icon;
#[cfg(feature = "tray")]
use slowshell_widgets::{EventWrapper, clickable};

use crate::ComponentContext;
#[cfg(feature = "tray")]
use crate::{MenuConfig, popup_open_action};

pub(super) fn query_nowplaying(store: &Store) -> (Option<(String, String)>, bool) {
  let Some(shared) = store.borrow::<SharedAudioState>() else {
    return (None, false);
  };
  let Ok(player_lock) = shared.player.lock() else {
    return (None, false);
  };
  let Some(player) = player_lock.as_ref() else {
    return (None, false);
  };
  if player.title.is_empty() {
    return (None, false);
  }
  (Some((player.artist.clone(), player.title.clone())), true)
}

pub(super) fn render_workspaces_dots<'a>(
  config: &'a Config,
  store: &'a Store,
  ctx: &ComponentContext,
) -> Option<Element<'a, ItemMessage>> {
  let state = store.borrow::<CompositorStore>()?.state().ok()?;

  let dot_computed = config.computed(&["notch", "workspaces", "dot"]);
  let active_width = dot_computed.length("width-active").unwrap_or(12.0);
  let inactive_width = dot_computed.length("width-inactive").unwrap_or(6.0);
  let dot_height = dot_computed.length("height").unwrap_or(6.0);
  let dot_gap = dot_computed.length("gap").unwrap_or(4.0);

  let active_style = config.container_style(&["notch", "workspaces", "dot", "active"]);
  let inactive_style = config.container_style(&["notch", "workspaces", "dot"]);

  let dots: Vec<Element<'a, ItemMessage>> = state
    .workspaces
    .iter()
    .filter_map(|ws| {
      if ws.output.as_ref().map_or(false, |out| out != ctx.monitor) {
        return None;
      }
      let is_active = ws.is_active;
      let dot_width = if is_active {
        active_width
      } else {
        inactive_width
      };
      let style = if is_active {
        active_style
      } else {
        inactive_style
      };
      let dot = container(Space::new())
        .width(Length::Fixed(dot_width))
        .height(Length::Fixed(dot_height))
        .style(move |_| style);
      let idx = ws.idx;
      Some(clickable_or_dot(dot.into(), idx))
    })
    .collect();

  if dots.is_empty() {
    return None;
  }

  Some(row(dots).spacing(dot_gap).align_y(Alignment::Center).into())
}

fn clickable_or_dot<'a>(dot: Element<'a, ItemMessage>, id: u8) -> Element<'a, ItemMessage> {
  slowshell_widgets::clickable(dot, move |_, _, _| {
    Some(ItemMessage::Action(ListenerAction::FocusWorkspace(id)))
  })
}

pub(super) fn render_window<'a>(
  config: &'a Config,
  store: &'a Store,
  window_stat_key: Option<&str>,
  condense_to_icon: bool,
) -> Option<Element<'a, ItemMessage>> {
  let state = store.borrow::<CompositorStore>()?.state().ok()?;
  let window = state.active_window.as_ref()?;
  slowshell_commons::window::last_active_window().set(window.clone());

  let window_computed = config.computed(&["notch", "window"]);
  let icon_size = window_computed.length("icon-size").unwrap_or(13.0) as u16;

  let icon_elem = window_icon(&window.class, icon_size);

  if condense_to_icon {
    return Some(icon_elem);
  }

  let text_val = if let Some(key) = window_stat_key {
    window
      .metadata
      .get(key)
      .cloned()
      .unwrap_or_else(|| resolve_window_title(window, store))
  } else {
    resolve_window_title(window, store)
  };

  let max_len = 15;
  let truncated = if text_val.chars().count() > max_len {
    format!(
      "{}…",
      text_val.chars().take(max_len - 1).collect::<String>()
    )
  } else {
    text_val
  };

  let label_elem = config.text(truncated, &["notch", "window"]);

  Some(
    row![icon_elem, Space::new().width(4), label_elem]
      .align_y(Alignment::Center)
      .into(),
  )
}

fn resolve_window_title(window: &slowshell_core::Window, store: &Store) -> String {
  if let Some(name) = store
    .borrow::<DesktopEntries>()
    .map(|d| d.resolve_name(&window.class))
    .filter(|name| !name.is_empty())
  {
    name.to_string()
  } else if !window.class.is_empty() {
    window.class.clone()
  } else if !window.title.is_empty() {
    window.title.clone()
  } else {
    "Desktop".to_string()
  }
}

fn window_icon<'a>(class: &str, size: u16) -> Element<'a, ItemMessage> {
  Icon::any([class, "window", "application-x-executable"])
    .size(size)
    .into()
}

pub(super) fn render_nowplaying<'a>(
  config: &'a Config,
  artist: &str,
  title: &str,
) -> Element<'a, ItemMessage> {
  let palette = config.palette();
  let np_computed = config.computed(&["notch", "nowplaying"]);

  let name_truncated = if title.chars().count() > 10 {
    format!("{}…", title.chars().take(9).collect::<String>())
  } else {
    title.to_string()
  };

  let text_display = if artist.is_empty() {
    name_truncated
  } else {
    format!("{artist} - {name_truncated}")
  };

  let icon_color = np_computed
    .color("color-primary")
    .or_else(|| np_computed.color("color"))
    .map(|c| c.to_iced())
    .unwrap_or(palette.primary);
  let icon_size = np_computed.length("icon-size").unwrap_or(12.0) as u16;

  let icon = Icon::new("audio-x-generic-symbolic")
    .size(icon_size)
    .color(icon_color);

  let label = config.text(text_display, &["notch", "nowplaying"]);

  row![icon, Space::new().width(4), label]
    .align_y(Alignment::Center)
    .into()
}

pub(super) fn render_system<'a>(
  config: &'a Config,
  displays: &[String],
) -> Option<Element<'a, ItemMessage>> {
  if displays.is_empty() {
    return None;
  }

  let palette = config.palette();
  let sys_computed = config.computed(&["notch", "system"]);
  let gauge_size = sys_computed.length("gauge-size").unwrap_or(20.0);
  let cpu_color = sys_computed
    .color("color-cpu")
    .or_else(|| sys_computed.color("color"))
    .map(|c| c.to_iced())
    .unwrap_or(palette.green);
  let mem_color = sys_computed
    .color("color-mem")
    .or_else(|| sys_computed.color("color-secondary"))
    .map(|c| c.to_iced())
    .unwrap_or(palette.blue);
  let track_color = sys_computed
    .color("color-track")
    .or_else(|| sys_computed.color("color-faded"))
    .map(|c| c.to_iced())
    .unwrap_or(Color {
      a: 0.25,
      ..palette.overlay
    });
  let gap = sys_computed.length("gap").unwrap_or(6.0);

  let sys = system_shared();
  let Ok(snapshot) = sys.snapshot.lock() else {
    return None;
  };

  let mut gauges: Vec<Element<'a, ItemMessage>> = Vec::new();

  for disp in displays {
    match disp.as_str() {
      "cpu" => {
        let cpu_pct = snapshot.cpu_usage.clamp(0.0, 100.0);
        gauges.push(render_circular_gauge(
          cpu_pct,
          if cpu_pct > 70. {
            palette.red
          } else if cpu_pct > 50. {
            palette.yellow
          } else {
            cpu_color
          },
          track_color,
          "cpu-symbolic",
          gauge_size,
        ));
      }
      "mem" => {
        let mem_pct = snapshot.mem_usage.clamp(0.0, 100.0);
        gauges.push(render_circular_gauge(
          mem_pct,
          if mem_pct > 70. {
            palette.red
          } else if mem_pct > 50. {
            palette.yellow
          } else {
            mem_color
          },
          track_color,
          "memory-symbolic",
          gauge_size,
        ));
      }
      _ => {}
    }
  }

  if gauges.is_empty() {
    return None;
  }

  Some(row(gauges).spacing(gap).align_y(Alignment::Center).into())
}

pub fn render_circular_gauge<'a>(
  pct: f32,
  fg: Color,
  bg: Color,
  icon_name: &'static str,
  size: f32,
) -> Element<'a, ItemMessage> {
  let pct = if pct.is_finite() {
    pct.clamp(0.0, 100.0)
  } else {
    0.0
  };
  let fg_hex = format!(
    "#{:02x}{:02x}{:02x}",
    (fg.r * 255.0) as u8,
    (fg.g * 255.0) as u8,
    (fg.b * 255.0) as u8
  );
  let bg_hex = format!(
    "#{:02x}{:02x}{:02x}",
    (bg.r * 255.0) as u8,
    (bg.g * 255.0) as u8,
    (bg.b * 255.0) as u8
  );
  let bg_opacity = 0.25;

  let svg_str = format!(
    r##"<svg viewBox="0 0 36 36" width="{size}" height="{size}" xmlns="http://www.w3.org/2000/svg">
      <path d="M18 2.0845 a 15.9155 15.9155 0 0 1 0 31.831 a 15.9155 15.9155 0 0 1 0 -31.831"
        fill="none" stroke="{bg_hex}" stroke-width="3.5" stroke-opacity="{bg_opacity}" />
      <path d="M18 2.0845 a 15.9155 15.9155 0 0 1 0 31.831 a 15.9155 15.9155 0 0 1 0 -31.831"
        fill="none" stroke="{fg_hex}" stroke-width="3.5" stroke-dasharray="{pct:.1}, 100" stroke-linecap="round" />
    </svg>"##
  );

  let gauge_svg = svg(svg::Handle::from_memory(svg_str.into_bytes()))
    .width(Length::Fixed(size))
    .height(Length::Fixed(size));

  let icon_center = container(
    Icon::any([icon_name, "applications-system-symbolic"])
      .size(9)
      .color(fg),
  )
  .width(Length::Fixed(size))
  .height(Length::Fixed(size))
  .align_x(Alignment::Center)
  .align_y(Alignment::Center);

  iced::widget::stack([gauge_svg.into(), icon_center.into()]).into()
}

pub(super) fn render_network<'a>(config: &'a Config, store: &'a Store) -> Element<'a, ItemMessage> {
  let palette = config.palette();
  let net_computed = config.computed(&["notch", "network"]);
  let icon_color = net_computed
    .color("color")
    .map(|c| c.to_iced())
    .unwrap_or(palette.subtext);
  let icon_size = net_computed.length("icon-size").unwrap_or(13.0) as u16;

  let net_icon = if let Some(shared_net) = store.borrow::<SharedNetworkState>()
    && let Ok(state) = shared_net.state.lock()
  {
    if let Some(wifi) = &state.wifi_connected {
      signal_icon(wifi.signal)
    } else if let Some(eth) = &state.ethernet
      && eth.connected
    {
      "network-wired-symbolic"
    } else {
      "network-wireless-offline-symbolic"
    }
  } else {
    "network-wireless-signal-excellent-symbolic"
  };

  let net_elem: Element<'a, ItemMessage> =
    Icon::new(net_icon).size(icon_size).color(icon_color).into();

  let has_connected_bt = store
    .borrow::<SharedBluetoothState>()
    .map(|shared| {
      shared.powered.load(Ordering::Relaxed)
        && shared
          .state
          .lock()
          .map(|s| s.devices.iter().any(|d| d.connected))
          .unwrap_or(false)
    })
    .unwrap_or(false);

  if has_connected_bt {
    let bt_elem: Element<'a, ItemMessage> = Icon::new("bluetooth-active-symbolic")
      .size(icon_size)
      .color(icon_color)
      .into();
    row![net_elem, Space::new().width(4), bt_elem]
      .align_y(Alignment::Center)
      .into()
  } else {
    net_elem
  }
}

pub(super) fn render_clock<'a>(config: &'a Config, fmt: &str) -> Element<'a, ItemMessage> {
  let time_str = crate::format_local_time(fmt, "%H:%M");
  config.text(time_str, &["notch", "clock"]).into()
}

#[cfg(feature = "power")]
pub(super) fn render_battery<'a>(
  config: &'a Config,
  store: &'a Store,
  battery_status: bool,
) -> Option<Element<'a, ItemMessage>> {
  let shared = store
    .borrow::<SharedPowerState>()
    .cloned()
    .unwrap_or_else(slowshell_services::power::shared);
  let Ok(data) = shared.data.lock() else {
    return None;
  };

  let percent = data.percent;
  let charging = data.charging;

  if percent.is_none() && !charging {
    return None;
  }

  let palette = config.palette();
  let bat_computed = config.computed(&["notch", "battery"]);
  let icon_size = bat_computed.length("icon-size").unwrap_or(13.0) as u16;
  let text_color = bat_computed
    .color("color")
    .map(|c| c.to_iced())
    .unwrap_or(palette.subtext);
  let charging_color = bat_computed
    .color("color-charging")
    .or_else(|| bat_computed.color("color-primary"))
    .map(|c| c.to_iced())
    .unwrap_or(palette.primary);
  let danger_color = bat_computed
    .color("color-danger")
    .map(|c| c.to_iced())
    .unwrap_or(palette.red);
  let warning_color = bat_computed
    .color("color-warning")
    .map(|c| c.to_iced())
    .unwrap_or(palette.yellow);

  let icon_name = battery_icon(charging, percent);
  let icon_color = if charging {
    charging_color
  } else if let Some(p) = percent {
    if p <= 20 {
      danger_color
    } else if p <= 40 {
      warning_color
    } else {
      text_color
    }
  } else {
    text_color
  };

  let icon_elem = Icon::new(icon_name).size(icon_size).color(icon_color);

  let show_percentage = battery_status || percent.map_or(false, |p| p < 20);

  let elem: Element<'a, ItemMessage> = if show_percentage {
    let status_str = match (percent, charging) {
      (Some(p), _) => Some(format!("{p}%")),
      (None, true) => Some("AC".to_string()),
      (None, false) => None,
    };
    if let Some(txt) = status_str {
      let label = config.text(txt, &["notch", "battery"]);
      row![icon_elem, Space::new().width(4), label]
        .align_y(Alignment::Center)
        .into()
    } else {
      icon_elem.into()
    }
  } else {
    icon_elem.into()
  };

  Some(elem)
}

#[cfg(not(feature = "power"))]
pub(super) fn render_battery<'a>(
  _config: &'a Config,
  _store: &'a Store,
  _battery_status: bool,
) -> Option<Element<'a, ItemMessage>> {
  None
}

#[cfg(feature = "audio")]
pub(super) fn render_sound<'a>(
  config: &'a Config,
  store: &'a Store,
  show_percent: bool,
) -> Option<Element<'a, ItemMessage>> {
  let shared = store.borrow::<SharedAudioState>()?;
  let state = shared.state.lock().ok()?;
  let vol = state.volume;
  let muted = state.muted;

  let palette = config.palette();
  let sound_computed = config.computed(&["notch", "sound"]);
  let icon_size = sound_computed.length("icon-size").unwrap_or(13.0) as u16;
  let icon_color = if muted {
    sound_computed
      .color("color-faded")
      .map(|c| c.to_iced())
      .unwrap_or(palette.subtext)
  } else {
    sound_computed
      .color("color")
      .map(|c| c.to_iced())
      .unwrap_or(palette.text)
  };

  let icon_name = volume_icon(vol, muted);
  let icon_elem = Icon::new(icon_name).size(icon_size).color(icon_color);

  let elem: Element<'a, ItemMessage> = if show_percent {
    let pct = (vol * 100.0).round() as u32;
    let label_text = if muted {
      "muted".to_string()
    } else {
      format!("{pct}%")
    };
    let label = config.text(label_text, &["notch", "sound"]);
    row![icon_elem, Space::new().width(4), label]
      .align_y(Alignment::Center)
      .into()
  } else {
    icon_elem.into()
  };

  Some(elem)
}

#[cfg(feature = "power")]
pub(super) fn render_brightness<'a>(
  config: &'a Config,
  store: &'a Store,
  show_percent: bool,
) -> Option<Element<'a, ItemMessage>> {
  let shared = store
    .borrow::<SharedPowerState>()
    .cloned()
    .unwrap_or_else(slowshell_services::power::shared);
  let data = shared.data.lock().ok()?;
  let brightness = data.brightness_percent;

  let palette = config.palette();
  let bright_computed = config.computed(&["notch", "brightness"]);
  let icon_size = bright_computed.length("icon-size").unwrap_or(13.0) as u16;
  let icon_color = bright_computed
    .color("color")
    .map(|c| c.to_iced())
    .unwrap_or(palette.subtext);

  let icon_name = brightness_icon(brightness);
  let icon_elem = Icon::new(icon_name).size(icon_size).color(icon_color);

  let elem: Element<'a, ItemMessage> = if show_percent {
    let label = config.text(format!("{brightness}%"), &["notch", "brightness"]);
    row![icon_elem, Space::new().width(4), label]
      .align_y(Alignment::Center)
      .into()
  } else {
    icon_elem.into()
  };

  Some(elem)
}

#[cfg(feature = "tray")]
pub(super) fn render_tray<'a>(
  config: &'a Config,
  ctx: &ComponentContext,
  tray_bounds: Arc<Mutex<Option<iced::Rectangle>>>,
) -> Option<Element<'a, ItemMessage>> {
  let items = slowshell_services::tray::shared()
    .state
    .lock()
    .unwrap_or_else(|e| e.into_inner())
    .items
    .clone();

  if items.is_empty() {
    return None;
  }

  let tray_computed = config.computed(&["notch", "tray"]);
  let color = tray_computed
    .color("color")
    .map(|c| c.to_iced())
    .unwrap_or(config.palette().text);
  let icon_size = tray_computed.length("icon-size").unwrap_or(13.0) as u16;
  let gap = tray_computed.length("gap").unwrap_or(6.0);

  let shared = slowshell_services::tray::shared().clone();
  let position = ctx.position;
  let menu_suppressed = ctx.menu_suppressed;
  let monitor = ctx.monitor.to_ustr();

  let mut tray_elements: Vec<Element<'a, ItemMessage>> = Vec::new();

  for item in items.iter() {
    if let Some(el) = render_tray_item(item, icon_size, color) {
      let shared = shared.clone();
      let address = item.address.clone();
      let menu_path = item.menu_path.clone();
      let monitor = monitor.clone();
      let has_menu = menu_path.is_some();

      let el = clickable(el, move |_event, _layout, cursor| {
        if has_menu {
          if menu_suppressed {
            return None;
          }
          let Some(point) = cursor.position() else {
            return None;
          };
          *shared
            .selected
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(address.clone());
          shared.reset_nav();
          if let Some(path) = &menu_path {
            let _ = shared.cmd_tx.send(TrayCmd::AboutToShow {
              address: address.clone(),
              menu_path: path.clone(),
              submenu_id: 0,
            });
          }
          let action = popup_open_action(
            &MenuConfig {
              content: "menus/tray".into(),
              panel_name: None,
              position,
            },
            point,
            &monitor,
          );
          Some(ItemMessage::Action(action))
        } else {
          let point = cursor.position().unwrap_or_default();
          let _ = shared.cmd_tx.send(TrayCmd::ActivateDefault {
            address: address.clone(),
            x: point.x as i32,
            y: point.y as i32,
          });
          None
        }
      });
      tray_elements.push(el);
    }
  }

  if tray_elements.is_empty() {
    return None;
  }

  let tray_row = row(tray_elements).spacing(gap).align_y(Alignment::Center);

  let tb = tray_bounds.clone();
  Some(
    EventWrapper::new(tray_row.into(), move |_event, layout, _cursor| {
      if let Ok(mut lock) = tb.lock() {
        *lock = Some(layout.bounds());
      }
      None
    })
    .into(),
  )
}

#[cfg(not(feature = "tray"))]
pub(super) fn render_tray<'a>(
  _config: &'a Config,
  _ctx: &ComponentContext,
  _tray_bounds: std::sync::Arc<std::sync::Mutex<Option<iced::Rectangle>>>,
) -> Option<Element<'a, ItemMessage>> {
  None
}

#[cfg(feature = "tray")]
fn render_tray_item<'a>(
  item: &TrayItem,
  size: u16,
  color: Color,
) -> Option<Element<'a, ItemMessage>> {
  if let Some(name) = &item.icon_name {
    let mut icon = Icon::new(name.clone()).size(size);
    if name.contains("symbolic") {
      icon = icon.color(color);
    }
    return Some(icon.into());
  }

  if let Some((w, h, rgba)) = &item.pixmap {
    if *w > 0
      && *h > 0
      && (*w as usize)
        .checked_mul(*h as usize)
        .and_then(|n| n.checked_mul(4))
        == Some(rgba.len())
    {
      let handle = Icon::<ItemMessage>::from_pixmap(&item.address, *w, *h, rgba);
      return Some(
        iced::widget::image(handle)
          .width(Length::Fixed(size as f32))
          .height(Length::Fixed(size as f32))
          .into(),
      );
    }
  }

  None
}

pub(super) fn render_notch_status<'a>(
  config: &'a Config,
  status: &NotchStatus,
) -> Element<'a, ItemMessage> {
  let computed = config.computed(&["notch", "status"]);
  let icon_size = computed.length("icon-size").unwrap_or(13.0) as u16;
  let color = computed
    .color("color")
    .map(|c| c.to_iced())
    .unwrap_or(config.palette().text);

  match status {
    NotchStatus::Icon(icon) => Icon::new(icon.clone()).size(icon_size).color(color).into(),
    NotchStatus::Text(text) => config.text(text.clone(), &["notch", "status"]).into(),
    NotchStatus::IconText(icon, text) => row![
      Icon::new(icon.clone()).size(icon_size).color(color),
      Space::new().width(4),
      config.text(text.clone(), &["notch", "status"])
    ]
    .align_y(Alignment::Center)
    .into(),
  }
}
