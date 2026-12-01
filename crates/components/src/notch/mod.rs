mod config;
mod render;

pub use config::{
  parse_battery_status, parse_brightness_status, parse_clock_format, parse_notch_elements,
  parse_priority, parse_sound_status, parse_system_displays,
};
pub use render::render_circular_gauge;

use std::{
  collections::HashSet,
  sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
  },
};

use iced::{
  Alignment, Color, Element,
  widget::{Space, column, container, row},
};
use slowshell_commons::power::POWER_CHANGED;
#[cfg(feature = "power")]
use slowshell_commons::power::SharedPowerState;
#[cfg(feature = "tray")]
use slowshell_commons::tray::SharedTrayState;
use slowshell_commons::{
  audio::AUDIO_CHANGED,
  bluetooth::BT_CHANGED,
  network::NET_CHANGED,
  notch::NOTCH_STATUS_CHANGED,
  notifications::{NOTIF_CHANGED, SharedNotificationState},
  panels::{PanelEdge, PanelOrientation},
  popups::{PopupPosition, PopupSettings},
};
#[cfg(feature = "audio")]
use slowshell_commons::audio::SharedAudioState;
use slowshell_config::Config;
use slowshell_core::{
  Store,
  listeners::{CompositorEvent, FdHandle, ListenerAction},
  message::{EventFilter, ItemEffect, ItemMessage},
  types::{PayloadBox, ToUstr, Ustr},
};
#[cfg(feature = "notifications")]
use slowshell_services::notifications::ensure as ensure_notifications;
#[cfg(feature = "tray")]
use slowshell_services::tray::TRAY_TICK;
use slowshell_services::util::drain_signal_fd;
use slowshell_widgets::{ComponentOptions, EventWrapper, Icon, separator};

use crate::{Component, ComponentContext};

#[cfg(feature = "power")]
use self::render::render_brightness;
#[cfg(feature = "audio")]
use self::render::render_sound;
use self::render::{
  query_nowplaying, render_battery, render_clock, render_network, render_notch_status,
  render_nowplaying, render_system, render_tray, render_window, render_workspaces_dots,
};

const NOTCH_TICK: &str = "component/notch.tick";
const NOTCH_PASSIVE_DISMISS: &str = "component/notch.passive_dismiss";
const PASSIVE_DURATION: std::time::Duration = std::time::Duration::from_millis(2500);

pub struct Notch {
  hovered: Arc<Mutex<HashSet<Ustr>>>,
  tray_bounds: Arc<Mutex<Option<iced::Rectangle>>>,
  tick_timer_fd: Option<i32>,
  passive_timer_fd: Mutex<Option<i32>>,
  started_services: Vec<String>,
  #[cfg(feature = "tray")]
  last_tray_revision: u64,
  last_notif_revision: AtomicU64,
  #[cfg(feature = "audio")]
  last_audio_state: Arc<Mutex<Option<(f32, bool)>>>,
  #[cfg(feature = "audio")]
  sound_passive_until: Arc<Mutex<Option<std::time::Instant>>>,
  #[cfg(feature = "power")]
  last_brightness: Arc<Mutex<Option<u8>>>,
  #[cfg(feature = "power")]
  brightness_passive_until: Arc<Mutex<Option<std::time::Instant>>>,
}

impl Default for Notch {
  fn default() -> Self {
    Self::new()
  }
}

impl Notch {
  pub fn new() -> Self {
    Self {
      hovered: Arc::new(Mutex::new(HashSet::new())),
      tray_bounds: Arc::new(Mutex::new(None)),
      tick_timer_fd: None,
      passive_timer_fd: Mutex::new(None),
      started_services: Vec::new(),
      #[cfg(feature = "tray")]
      last_tray_revision: 0,
      last_notif_revision: AtomicU64::new(0),
      #[cfg(feature = "audio")]
      last_audio_state: Arc::new(Mutex::new(None)),
      #[cfg(feature = "audio")]
      sound_passive_until: Arc::new(Mutex::new(None)),
      #[cfg(feature = "power")]
      last_brightness: Arc::new(Mutex::new(None)),
      #[cfg(feature = "power")]
      brightness_passive_until: Arc::new(Mutex::new(None)),
    }
  }

  fn arm_passive_timer(&self, store: &Store) {
    let Some(handle) = store.borrow::<FdHandle>() else {
      return;
    };
    let mut timer = self
      .passive_timer_fd
      .lock()
      .unwrap_or_else(|e| e.into_inner());
    if let Some(old_fd) = timer.take() {
      handle.stop_timer(old_fd);
    }
    if let Ok(fd) = handle.set_named_timer(PASSIVE_DURATION, NOTCH_PASSIVE_DISMISS) {
      *timer = Some(fd);
    }
  }

  #[cfg(feature = "tray")]
  fn redraw_tray_if_changed(&mut self) -> ItemEffect {
    let revision = slowshell_services::tray::shared()
      .revision
      .load(Ordering::Relaxed);
    if revision != self.last_tray_revision {
      self.last_tray_revision = revision;
      ItemEffect::Redraw
    } else {
      ItemEffect::None
    }
  }

  fn redraw_notif_if_changed(&self, store: &Store) -> ItemEffect {
    if let Some(shared) = store.borrow::<SharedNotificationState>() {
      let rev = shared.revision.load(Ordering::SeqCst);
      let old = self.last_notif_revision.swap(rev, Ordering::SeqCst);
      if rev != old {
        return ItemEffect::Redraw;
      }
    }
    ItemEffect::None
  }

  #[cfg(feature = "audio")]
  fn check_audio_change(&self, store: &Store) -> ItemEffect {
    let Some(shared) = store.borrow::<SharedAudioState>() else {
      return ItemEffect::None;
    };
    let Ok(state) = shared.state.lock() else {
      return ItemEffect::None;
    };
    let cur_vol = state.volume;
    let cur_muted = state.muted;
    let mut last_guard = self
      .last_audio_state
      .lock()
      .unwrap_or_else(|e| e.into_inner());
    let changed = match *last_guard {
      Some((old_vol, old_muted)) => (cur_vol - old_vol).abs() > 0.001 || cur_muted != old_muted,
      None => false,
    };
    *last_guard = Some((cur_vol, cur_muted));

    if changed {
      *self
        .sound_passive_until
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(std::time::Instant::now() + PASSIVE_DURATION);
      self.arm_passive_timer(store);
    }

    ItemEffect::Redraw
  }

  #[cfg(not(feature = "audio"))]
  fn check_audio_change(&self, _store: &Store) -> ItemEffect {
    ItemEffect::Redraw
  }

  #[cfg(feature = "power")]
  fn check_power_change(&self, store: &Store) -> ItemEffect {
    let shared = store
      .borrow::<SharedPowerState>()
      .cloned()
      .unwrap_or_else(slowshell_services::power::shared);
    let Ok(data) = shared.data.lock() else {
      return ItemEffect::None;
    };
    let cur_brightness = data.brightness_percent;
    let mut last_guard = self
      .last_brightness
      .lock()
      .unwrap_or_else(|e| e.into_inner());
    let changed = match *last_guard {
      Some(old_b) => cur_brightness != old_b,
      None => false,
    };
    *last_guard = Some(cur_brightness);

    if changed {
      *self
        .brightness_passive_until
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(std::time::Instant::now() + PASSIVE_DURATION);
      self.arm_passive_timer(store);
    }

    ItemEffect::Redraw
  }

  #[cfg(not(feature = "power"))]
  fn check_power_change(&self, _store: &Store) -> ItemEffect {
    ItemEffect::Redraw
  }

  fn dismiss_passive(&self) -> ItemEffect {
    let now = std::time::Instant::now();
    let mut redraw = false;
    #[cfg(feature = "audio")]
    {
      let mut until = self
        .sound_passive_until
        .lock()
        .unwrap_or_else(|e| e.into_inner());
      if let Some(t) = *until {
        if now >= t {
          *until = None;
          redraw = true;
        }
      }
    }
    #[cfg(feature = "power")]
    {
      let mut until = self
        .brightness_passive_until
        .lock()
        .unwrap_or_else(|e| e.into_inner());
      if let Some(t) = *until {
        if now >= t {
          *until = None;
          redraw = true;
        }
      }
    }
    if redraw {
      ItemEffect::Redraw
    } else {
      ItemEffect::None
    }
  }
}

impl Component for Notch {
  fn events(&self) -> Vec<EventFilter> {
    #[allow(unused_mut)]
    let mut events = vec![
      EventFilter::Compositor(
        CompositorEvent::WORKSPACES
          | CompositorEvent::WINDOWS
          | CompositorEvent::FOCUS
          | CompositorEvent::MONITORS,
      ),
      EventFilter::Named("compositor.focus".into()),
      EventFilter::Named(AUDIO_CHANGED.into()),
      EventFilter::Named(NET_CHANGED.into()),
      EventFilter::Named(BT_CHANGED.into()),
      EventFilter::Named(NOTCH_STATUS_CHANGED.into()),
      EventFilter::Named(NOTIF_CHANGED.into()),
      EventFilter::Named(NOTCH_PASSIVE_DISMISS.into()),
      EventFilter::Named(NOTCH_TICK.into()),
      EventFilter::Named("config.reload".into()),
    ];
    #[cfg(feature = "power")]
    {
      events.push(EventFilter::Named(
        slowshell_commons::power::POWER_CHANGED.into(),
      ));
    }
    #[cfg(feature = "tray")]
    {
      events.push(EventFilter::Named(TRAY_TICK.into()));
    }
    events
  }

  fn foreground_services(&self) -> Vec<String> {
    vec![
      #[cfg(feature = "audio")]
      "audio".into(),
      #[cfg(feature = "power")]
      "power".into(),
      #[cfg(feature = "bluetooth")]
      "bluetooth".into(),
      #[cfg(feature = "network")]
      "network".into(),
      #[cfg(feature = "notifications")]
      "notifications".into(),
      #[cfg(feature = "tray")]
      "tray".into(),
    ]
  }

  fn watch(&mut self, store: &mut Store, options: Option<&ComponentOptions>) {
    #[cfg(feature = "audio")]
    {
      let shared = slowshell_services::audio::ensure(store);
      if let Ok(state) = shared.state.lock() {
        *self
          .last_audio_state
          .lock()
          .unwrap_or_else(|e| e.into_inner()) = Some((state.volume, state.muted));
      }
      slowshell_services::start_foreground(store, "audio");
    }
    #[cfg(feature = "network")]
    {
      slowshell_services::network::ensure(store);
      slowshell_services::start_foreground(store, "network");
    }
    #[cfg(feature = "bluetooth")]
    {
      slowshell_services::bluetooth::ensure(store);
      slowshell_services::start_foreground(store, "bluetooth");
    }
    #[cfg(feature = "tray")]
    {
      slowshell_services::tray::ensure(store);
      slowshell_services::start_foreground(store, "tray");
    }
    #[cfg(feature = "notifications")]
    {
      ensure_notifications(store);
      slowshell_services::start_foreground(store, "notifications");
    }
    #[cfg(feature = "power")]
    {
      let shared = slowshell_services::power::ensure(store);
      if let Ok(data) = shared.data.lock() {
        *self
          .last_brightness
          .lock()
          .unwrap_or_else(|e| e.into_inner()) = Some(data.brightness_percent);
      }
      slowshell_services::start_foreground(store, "power");
    }

    let elements = parse_notch_elements(options);
    if elements.iter().any(|e| e == "system") {
      slowshell_services::system::ensure(store, std::time::Duration::from_secs(2));
    }

    if self.tick_timer_fd.is_none()
      && let Some(handle) = store.borrow::<FdHandle>()
      && let Ok(fd) = handle.set_named_interval(std::time::Duration::from_secs(2), NOTCH_TICK)
    {
      self.tick_timer_fd = Some(fd);
    }

    let previous = std::mem::take(&mut self.started_services);
    for old_name in previous {
      if !elements.contains(&old_name) {
        slowshell_commons::notch::shared().with_service(&old_name, |service| {
          service.stop(store);
        });
      }
    }

    for name in elements {
      let already_started = self.started_services.iter().any(|s| s == &name);
      if !already_started {
        slowshell_commons::notch::shared().with_service(&name, |service| {
          service.start(store);
        });
        self.started_services.push(name);
      }
    }
  }

  fn stop(&mut self, store: &Store, _options: Option<&ComponentOptions>) {
    if let Some(handle) = store.borrow::<FdHandle>() {
      if let Some(fd) = self.tick_timer_fd.take() {
        handle.stop_timer(fd);
      }
      if let Some(fd) = self
        .passive_timer_fd
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
      {
        handle.stop_timer(fd);
      }
    }

    for name in self.started_services.drain(..) {
      slowshell_commons::notch::shared().with_service(&name, |service| {
        service.stop(store);
      });
    }
  }

  fn update(
    &mut self,
    _config: &Config,
    store: &mut Store,
    event: &ListenerAction,
    _options: Option<&ComponentOptions>,
  ) -> miette::Result<ItemEffect> {
    match event {
      ListenerAction::Signal { name, fd } if &**name == NOTIF_CHANGED => {
        drain_signal_fd(*fd);
        return Ok(self.redraw_notif_if_changed(store));
      }
      ListenerAction::Named(n) if &**n == NOTIF_CHANGED => {
        return Ok(self.redraw_notif_if_changed(store));
      }
      ListenerAction::Signal { name, fd }
        if &**name == NOTCH_PASSIVE_DISMISS
          || &**name == AUDIO_CHANGED
          || &**name == NET_CHANGED
          || &**name == BT_CHANGED
          || &**name == NOTCH_STATUS_CHANGED
          || &**name == POWER_CHANGED =>
      {
        drain_signal_fd(*fd);
        if &**name == NOTCH_PASSIVE_DISMISS {
          return Ok(self.dismiss_passive());
        }
        if &**name == AUDIO_CHANGED {
          return Ok(self.check_audio_change(store));
        }
        if &**name == POWER_CHANGED {
          return Ok(self.check_power_change(store));
        }
        return Ok(ItemEffect::Redraw);
      }
      ListenerAction::Named(n)
        if &**n == NOTCH_PASSIVE_DISMISS
          || &**n == AUDIO_CHANGED
          || &**n == NET_CHANGED
          || &**n == BT_CHANGED
          || &**n == NOTCH_STATUS_CHANGED
          || &**n == POWER_CHANGED
          || &**n == "compositor.focus"
          || &**n == "config.reload" =>
      {
        if &**n == NOTCH_PASSIVE_DISMISS {
          return Ok(self.dismiss_passive());
        }
        if &**n == AUDIO_CHANGED {
          return Ok(self.check_audio_change(store));
        }
        if &**n == POWER_CHANGED {
          return Ok(self.check_power_change(store));
        }
        return Ok(ItemEffect::Redraw);
      }
      ListenerAction::Named(n) if &**n == NOTCH_TICK => return Ok(ItemEffect::Redraw),
      ListenerAction::Timer { name, .. } if &**name == NOTCH_TICK => {
        return Ok(ItemEffect::Redraw);
      }
      ListenerAction::Timer { name, fd } if &**name == NOTCH_PASSIVE_DISMISS => {
        let mut timer = self
          .passive_timer_fd
          .lock()
          .unwrap_or_else(|e| e.into_inner());
        if *timer == Some(*fd) {
          *timer = None;
        }
        drop(timer);
        return Ok(self.dismiss_passive());
      }
      ListenerAction::UpdateCompositor(_) => return Ok(ItemEffect::Redraw),
      _ => {}
    }

    #[cfg(feature = "tray")]
    {
      if store.borrow::<SharedTrayState>().is_none() {
        store.insert(slowshell_services::tray::shared().clone());
      }
      match event {
        ListenerAction::Named(n) if &**n == TRAY_TICK => return Ok(self.redraw_tray_if_changed()),
        ListenerAction::Signal { name, fd } if &**name == TRAY_TICK => {
          drain_signal_fd(*fd);
          return Ok(self.redraw_tray_if_changed());
        }
        _ => {}
      }
    }
    let _ = (store, event);
    Ok(ItemEffect::None)
  }

  fn view<'a>(
    &'a self,
    config: &'a Config,
    store: &'a Store,
    ctx: &ComponentContext,
    options: Option<&ComponentOptions>,
  ) -> Element<'a, ItemMessage> {
    let palette = config.palette();

    let element_names = parse_notch_elements(options);
    let clock_format = parse_clock_format(options);
    let window_stat_key = options.and_then(|o| o.str("window-stat"));
    let system_displays = parse_system_displays(options);
    let priority_list = parse_priority(options);
    let shade_on_hover = options
      .and_then(|o| o.bool("shade-on-hover"))
      .unwrap_or(false);
    let battery_status = parse_battery_status(options);
    let sound_status = parse_sound_status(options);
    let brightness_status = parse_brightness_status(options);

    let explicit_sound = element_names.iter().any(|e| e == "sound");
    let explicit_brightness = element_names.iter().any(|e| e == "brightness");

    let is_sound_passive = if !explicit_sound {
      #[cfg(feature = "audio")]
      {
        self
          .sound_passive_until
          .lock()
          .ok()
          .and_then(|g| *g)
          .map_or(false, |until| std::time::Instant::now() < until)
      }
      #[cfg(not(feature = "audio"))]
      {
        false
      }
    } else {
      false
    };

    let is_brightness_passive = if !explicit_brightness {
      #[cfg(feature = "power")]
      {
        self
          .brightness_passive_until
          .lock()
          .ok()
          .and_then(|g| *g)
          .map_or(false, |until| std::time::Instant::now() < until)
      }
      #[cfg(not(feature = "power"))]
      {
        false
      }
    } else {
      false
    };

    let sep_height = config
      .computed(&["notch", "separator"])
      .length("height")
      .unwrap_or(7.0);

    let (nowplaying_info, is_nowplaying_active) = query_nowplaying(store);

    let condense_window = if let (Some(np_idx), Some(w_idx)) = (
      priority_list.iter().position(|p| p == "nowplaying"),
      priority_list.iter().position(|p| p == "window"),
    ) {
      np_idx < w_idx && is_nowplaying_active
    } else {
      is_nowplaying_active
    };

    let mut rendered_elements: Vec<Element<'a, ItemMessage>> = Vec::new();
    let mut tray_idx: Option<usize> = None;

    let incoming_notification = store
      .borrow::<SharedNotificationState>()
      .and_then(|shared| {
        let guard = shared.state.lock().ok()?;
        guard.popups.last().cloned()
      });

    if let Some(notif) = &incoming_notification {
      let notif_icon = notif
        .app_icon
        .as_deref()
        .unwrap_or("preferences-system-notifications-symbolic");
      let icon_elem = Icon::any([
        notif_icon,
        "preferences-system-notifications-symbolic",
        "dialog-information-symbolic",
      ])
      .size(13)
      .color(palette.primary);

      let summary = if notif.summary.chars().count() > 32 {
        format!("{}…", notif.summary.chars().take(31).collect::<String>())
      } else if notif.summary.is_empty() {
        "Notification".to_string()
      } else {
        notif.summary.clone()
      };

      let label_elem = config.text(summary, &["notch", "notification-title"]);

      rendered_elements.push(
        row![icon_elem, Space::new().width(6), label_elem]
          .align_y(Alignment::Center)
          .into(),
      );
    } else {
      let mut passive_sound_rendered = false;
      let mut passive_bright_rendered = false;

      for elem_name in &element_names {
        match elem_name.as_str() {
          "workspaces" => {
            if let Some(workspaces_elem) = render_workspaces_dots(config, store, ctx) {
              rendered_elements.push(workspaces_elem);
            }
          }
          "sep" => {
            rendered_elements.push(
              container(Space::new().height(sep_height).width(2.0))
                .padding([5, 0])
                .style(move |_t: &iced::Theme| container::Style {
                  background: Some(
                    Color {
                      a: 0.1,
                      ..config
                        .color(&["component"], "color-faded")
                        .unwrap_or(Color::from_rgb(0., 0., 0.))
                    }
                    .into(),
                  ),
                  border: iced::Border {
                    radius: 4.0.into(),
                    ..Default::default()
                  },
                  ..container::Style::default()
                })
                .into(),
            );
          }
          "sep-circle" => {
            rendered_elements.push(
              separator()
                .circle(true)
                .padding([0, 0])
                .size(5.0)
                .opacity(0.5)
                .color(
                  config
                    .color(&["component"], "color-faded")
                    .unwrap_or(Color::from_rgb(0., 0., 0.)),
                )
                .into(),
            );
          }
          "window" => {
            if let Some(window_elem) =
              render_window(config, store, window_stat_key, condense_window)
            {
              rendered_elements.push(window_elem);
            }
          }
          "nowplaying" => {
            if let Some((artist, title)) = &nowplaying_info {
              rendered_elements.push(render_nowplaying(config, artist, title));
            }
          }
          "system" => {
            if let Some(sys_elem) = render_system(config, &system_displays) {
              rendered_elements.push(sys_elem);
            }
          }
          "network" => {
            rendered_elements.push(render_network(config, store));
          }
          "battery" => {
            if let Some(battery_elem) = render_battery(config, store, battery_status) {
              rendered_elements.push(battery_elem);
            }
            if is_sound_passive && !passive_sound_rendered {
              #[cfg(feature = "audio")]
              if let Some(elem) = render_sound(config, store, true) {
                rendered_elements.push(elem);
                passive_sound_rendered = true;
              }
            }
            if is_brightness_passive && !passive_bright_rendered {
              #[cfg(feature = "power")]
              if let Some(elem) = render_brightness(config, store, true) {
                rendered_elements.push(elem);
                passive_bright_rendered = true;
              }
            }
          }
          "sound" =>
          {
            #[cfg(feature = "audio")]
            if let Some(sound_elem) = render_sound(config, store, sound_status) {
              rendered_elements.push(sound_elem);
            }
          }
          "brightness" => {
            #[cfg(feature = "power")]
            if let Some(bright_elem) = render_brightness(config, store, brightness_status) {
              rendered_elements.push(bright_elem);
            }
          }
          "clock" => {
            if is_sound_passive && !passive_sound_rendered {
              #[cfg(feature = "audio")]
              if let Some(elem) = render_sound(config, store, true) {
                rendered_elements.push(elem);
                passive_sound_rendered = true;
              }
            }
            if is_brightness_passive && !passive_bright_rendered {
              #[cfg(feature = "power")]
              if let Some(elem) = render_brightness(config, store, true) {
                rendered_elements.push(elem);
                passive_bright_rendered = true;
              }
            }
            rendered_elements.push(render_clock(config, clock_format));
          }
          "tray" => {
            if let Some(tray_elem) = render_tray(config, ctx, self.tray_bounds.clone()) {
              tray_idx = Some(rendered_elements.len());
              rendered_elements.push(tray_elem);
            }
          }
          custom_name => {
            if let Some(status) = slowshell_commons::notch::shared().get(custom_name) {
              rendered_elements.push(render_notch_status(config, &status));
            }
          }
        }
      }

      if is_sound_passive && !passive_sound_rendered {
        #[cfg(feature = "audio")]
        if let Some(elem) = render_sound(config, store, true) {
          rendered_elements.push(elem);
        }
      }
      if is_brightness_passive && !passive_bright_rendered {
        #[cfg(feature = "power")]
        if let Some(elem) = render_brightness(config, store, true) {
          rendered_elements.push(elem);
        }
      }
    }

    let notch_computed = config.computed(&["notch"]);
    let pad_v = notch_computed.length("padding-v").unwrap_or(3.0);
    let pad_h = notch_computed.length("padding-h").unwrap_or(10.0);
    let gap = notch_computed.length("gap").unwrap_or(8.0);

    let is_vertical = ctx.orientation == PanelOrientation::Vertical;
    let content: Element<'a, ItemMessage> = if is_vertical {
      column(rendered_elements)
        .spacing(gap)
        .align_x(Alignment::Center)
        .into()
    } else {
      row(rendered_elements)
        .spacing(gap)
        .align_y(Alignment::Center)
        .into()
    };

    let pill_style = config.container_style(&["notch"]);

    let pill = container(content)
      .padding([pad_v, pad_h])
      .style(move |_| pill_style);

    let hovered = self.hovered.clone();
    let tray_bounds_fallback = self.tray_bounds.clone();
    let panel_edge = ctx.position;
    let panel_name = ctx.panel_name.to_string();
    let monitor = ctx.monitor.to_ustr();
    let has_incoming_notif = incoming_notification.is_some();

    EventWrapper::new(pill.into(), move |event, layout, cursor| {
      let bounds = layout.bounds();
      let is_over_notch = cursor.is_over(bounds);

      let is_over_tray = {
        let mut over = false;
        if let Some(idx) = tray_idx {
          if let Some(row_layout) = layout.children().next() {
            if let Some(tray_child) = row_layout.children().nth(idx) {
              over = cursor.is_over(tray_child.bounds());
            }
          }
        }
        if !over {
          if let Ok(lock) = tray_bounds_fallback.lock() {
            over = lock.as_ref().map_or(false, |tb| cursor.is_over(*tb));
          }
        }
        over
      };

      if !is_over_notch || is_over_tray {
        hovered
          .lock()
          .unwrap_or_else(|e| e.into_inner())
          .remove(&monitor);
        return None;
      }

      let popup_pos = match panel_edge {
        PanelEdge::Top { .. } | PanelEdge::Bottom { .. } => (
          PopupPosition::Fixed(bounds.center_x() + 220.0),
          if !panel_name.is_empty() {
            PopupPosition::Panel {
              name: panel_name.clone().into(),
            }
          } else {
            PopupPosition::Fixed(0.0)
          },
        ),
        PanelEdge::Left { width } => (
          if !panel_name.is_empty() {
            PopupPosition::Panel {
              name: panel_name.clone().into(),
            }
          } else {
            PopupPosition::Fixed(width as f32)
          },
          PopupPosition::Fixed(bounds.center_y() + 310.0),
        ),
        PanelEdge::Right { .. } => (
          PopupPosition::Fixed(0.0),
          PopupPosition::Fixed(bounds.center_y() + 310.0),
        ),
      };

      let click_target = if has_incoming_notif {
        "menus/notifications"
      } else {
        "menus/shade"
      };

      let click_settings = PopupSettings {
        content: click_target.into(),
        panel_edge: Some(panel_edge),
        position: popup_pos.clone(),
        insets: true,
        monitor: Some(monitor.clone()),
      };

      let hover_settings = PopupSettings {
        content: "menus/shade".into(),
        panel_edge: Some(panel_edge),
        position: popup_pos,
        insets: true,
        monitor: Some(monitor.clone()),
      };

      match event {
        iced::Event::Mouse(iced::mouse::Event::CursorMoved { .. }) => {
          if shade_on_hover
            && hovered
              .lock()
              .unwrap_or_else(|e| e.into_inner())
              .insert(monitor.clone())
          {
            let open_action = ListenerAction::Payload {
              name: "popup.open".to_ustr(),
              payload: Some(PayloadBox::new(hover_settings)),
            };
            return Some(ItemMessage::Action(open_action));
          }
        }
        iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left)) => {
          let toggle_action = ListenerAction::Payload {
            name: "popup.toggle".to_ustr(),
            payload: Some(PayloadBox::new(click_settings)),
          };
          return Some(ItemMessage::Action(toggle_action));
        }
        _ => {}
      }

      None
    })
    .into()
  }
}
