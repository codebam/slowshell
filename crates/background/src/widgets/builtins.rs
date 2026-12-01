use std::{any::Any, collections::HashMap, time::Duration};

use iced::{
  Alignment, Color, Element, Length,
  widget::{column, container, image, row, text},
};
use iced_exwlshell::reexport::IcedId;
use slowshell_commons::audio::{AUDIO_CHANGED, AudioCmd, SharedAudioState};
use slowshell_config::Config;
use slowshell_core::{
  Store,
  listeners::{FdHandle, ListenerAction},
  message::{EventFilter, ItemEffect, ItemMessage},
};
use slowshell_widgets::{
  ComponentOptions, HoverBackground, Icon, Renderable, SystemMonOptions, clickable,
  mpris_cover_handle, render_system_mon_widget, set_sample_processes, truncate,
};

use crate::clock;

pub(super) fn format_local_time(format: &str, fallback: &str) -> String {
  use std::fmt::Write;

  let now = chrono::Local::now();
  let mut out = String::new();
  if write!(out, "{}", now.format(format)).is_ok() {
    return out;
  }

  out.clear();
  if write!(out, "{}", now.format(fallback)).is_ok() {
    out
  } else {
    now.format("%H:%M").to_string()
  }
}

fn replace_widget_timer(
  slot: &std::sync::Mutex<Option<i32>>,
  handle: &FdHandle,
  interval: Duration,
  name: &str,
) {
  let prev = {
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    match handle.set_named_interval(interval, name) {
      Ok(fd) => guard.replace(fd),
      Err(_) => None,
    }
  };
  if let Some(old_fd) = prev {
    handle.stop_timer(old_fd);
  }
}

fn stop_widget_timer(slot: &std::sync::Mutex<Option<i32>>, store: &Store) {
  let fd = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
  if let (Some(fd), Some(handle)) = (fd, store.borrow::<FdHandle>()) {
    handle.stop_timer(fd);
  }
}

// `name`, `icon`, `label`, `size`, `label-size`, `color`, `show-label`
#[derive(Default)]
pub struct DesktopIconWidget {
  entries: std::sync::Mutex<HashMap<String, slowshell_commons::desktop::AppEntry>>,
}

impl DesktopIconWidget {
  fn resolve_entry(
    &self,
    store: &Store,
    name: &str,
  ) -> Option<slowshell_commons::desktop::AppEntry> {
    if let Ok(guard) = self.entries.lock()
      && let Some(entry) = guard.get(name)
    {
      return Some(entry.clone());
    }

    let entry = store
      .borrow::<slowshell_commons::desktop::DesktopEntries>()
      .and_then(|entries| entries.find(name));

    if let Some(entry) = &entry
      && let Ok(mut guard) = self.entries.lock()
    {
      guard.insert(name.to_string(), entry.clone());
    }

    entry
  }
}

impl Renderable for DesktopIconWidget {
  fn view<'a>(
    &self,
    config: &'a Config,
    store: &'a Store,
    id: IcedId,
    data: &'a dyn Any,
  ) -> Element<'a, ItemMessage> {
    self.view_with_options(config, store, id, data, None)
  }

  fn initialize_with_options(
    &self,
    _config: &Config,
    store: &mut Store,
    _options: Option<&ComponentOptions>,
  ) -> Box<dyn Any + Send> {
    slowshell_commons::desktop::DesktopEntries::initialize_unless(store);
    Box::new(())
  }

  fn events(&self, _store: &Store) -> Vec<EventFilter> {
    vec![
      EventFilter::Named(slowshell_commons::desktop::DESKTOP_ENTRIES_CHANGED.into()),
      EventFilter::Named("apps.reload".into()),
    ]
  }

  fn on_event(
    &mut self,
    _config: &Config,
    _store: &mut Store,
    event: &ListenerAction,
  ) -> Option<ItemEffect> {
    match event {
      ListenerAction::Signal { name, fd }
        if &**name == slowshell_commons::desktop::DESKTOP_ENTRIES_CHANGED =>
      {
        slowshell_services::util::drain_signal_fd(*fd);
        if let Ok(mut entries) = self.entries.lock() {
          entries.clear();
        }
        Some(ItemEffect::Redraw)
      }
      ListenerAction::Named(name)
        if &**name == slowshell_commons::desktop::DESKTOP_ENTRIES_CHANGED =>
      {
        if let Ok(mut entries) = self.entries.lock() {
          entries.clear();
        }
        Some(ItemEffect::Redraw)
      }
      ListenerAction::Named(name) if &**name == "apps.reload" => {
        if let Ok(mut entries) = self.entries.lock() {
          entries.clear();
        }
        Some(ItemEffect::Redraw)
      }
      _ => None,
    }
  }

  fn view_with_options<'a>(
    &self,
    config: &'a Config,
    store: &'a Store,
    _id: IcedId,
    _data: &'a dyn Any,
    options: Option<&ComponentOptions>,
  ) -> Element<'a, ItemMessage> {
    let theme = config.palette();
    let size = options.and_then(|o| o.number("size")).unwrap_or(48.0) as u16;
    let label_size = options.and_then(|o| o.number("label-size")).unwrap_or(12.0);
    let show_label = options.and_then(|o| o.bool("show-label")).unwrap_or(true);

    let requested = options.and_then(|o| o.str("name"));
    let entry = requested.and_then(|name| self.resolve_entry(store, name));

    let icon_name = options
      .and_then(|o| o.str("icon"))
      .map(str::to_string)
      .or_else(|| entry.as_ref().and_then(|entry| entry.icon.clone()));

    let label = options
      .and_then(|o| o.str("label"))
      .map(str::to_string)
      .or_else(|| entry.as_ref().map(|entry| entry.name.clone()))
      .or_else(|| requested.map(str::to_string));

    let icon = match icon_name {
      Some(name) => Icon::any([name, "application-x-executable".to_string()]),
      None => match options.and_then(|o| o.strings("icons")) {
        Some(names) => Icon::any(names),
        None => Icon::new("application-x-executable"),
      },
    };

    let icon = match options
      .and_then(|o| o.str("color"))
      .and_then(|name| theme.color(name))
    {
      Some(color) => icon.size(size).color(color).into_element(),
      None => icon.size(size).into_element(),
    };

    let mut content = column![icon].spacing(4).align_x(Alignment::Center);

    if show_label && let Some(label) = label {
      content = content.push(text(label).size(label_size).color(theme.text));
    }

    let content: Element<'a, ItemMessage> = content.into();

    match entry {
      Some(entry) => {
        let exec = entry.exec.clone();
        let hovered = HoverBackground::new(
          content,
          Color {
            a: 0.18,
            ..theme.primary
          },
          8.0,
        );

        clickable(hovered.into(), move |_, _, _| {
          slowshell_commons::desktop::spawn_exec(&exec);
          None
        })
      }
      None => content,
    }
  }
}

// `format`, `format-2`, `interval`, `size`, `analog`,
// `label-size`, `color`, `color-2`, `label`
pub struct ClockWidget {
  hand_cache: clock::HandCache,
  timer_fd: std::sync::Mutex<Option<i32>>,
}

impl ClockWidget {
  pub fn new() -> Self {
    Self {
      hand_cache: clock::HandCache::default(),
      timer_fd: std::sync::Mutex::new(None),
    }
  }
}

impl Default for ClockWidget {
  fn default() -> Self {
    Self::new()
  }
}

const CLOCK_TICK: &str = "widgets/clock.tick";

impl Renderable for ClockWidget {
  fn view<'a>(
    &self,
    config: &'a Config,
    store: &'a Store,
    id: IcedId,
    data: &'a dyn Any,
  ) -> Element<'a, ItemMessage> {
    self.view_with_options(config, store, id, data, None)
  }

  fn initialize_with_options(
    &self,
    _config: &Config,
    store: &mut Store,
    options: Option<&ComponentOptions>,
  ) -> Box<dyn Any + Send> {
    let format = options.and_then(|o| o.str("format")).unwrap_or("%H:%M");
    let format_2 = options.and_then(|o| o.str("format-2")).unwrap_or_default();
    let interval = options
      .and_then(|o| o.int("interval"))
      .map(|interval| interval.clamp(1, 3600) as u64)
      .unwrap_or(if format.contains("%S") || format_2.contains("%S") {
        1
      } else {
        60
      });

    if let Some(handle) = store.borrow::<FdHandle>() {
      replace_widget_timer(
        &self.timer_fd,
        handle,
        Duration::from_secs(interval),
        CLOCK_TICK,
      );
    }

    Box::new(())
  }

  fn events(&self, _store: &Store) -> Vec<EventFilter> {
    vec![EventFilter::Named(CLOCK_TICK.into())]
  }

  fn on_event(
    &mut self,
    _config: &Config,
    _store: &mut Store,
    event: &ListenerAction,
  ) -> Option<ItemEffect> {
    match event {
      ListenerAction::Timer { name, .. } if &**name == CLOCK_TICK => Some(ItemEffect::Redraw),
      ListenerAction::Named(name) if &**name == CLOCK_TICK => Some(ItemEffect::Redraw),
      _ => None,
    }
  }

  fn close(&mut self, store: &mut Store) {
    stop_widget_timer(&self.timer_fd, store);
  }

  fn view_with_options<'a>(
    &self,
    config: &'a Config,
    _store: &'a Store,
    _id: IcedId,
    _data: &'a dyn Any,
    options: Option<&ComponentOptions>,
  ) -> Element<'a, ItemMessage> {
    if options
      .and_then(|options| options.bool("analog"))
      .unwrap_or(false)
    {
      return clock::view(config, options, &self.hand_cache);
    }

    let theme = config.palette();
    let format = options.and_then(|o| o.str("format")).unwrap_or("%H:%M");
    let size = options.and_then(|o| o.number("size")).unwrap_or(28.0);
    let label_size = options.and_then(|o| o.number("label-size")).unwrap_or(11.0);

    let color = options
      .and_then(|o| o.str("color"))
      .and_then(|name| theme.color(name))
      .unwrap_or(theme.text);

    let value = format_local_time(format, "%H:%M");

    let mut content = column![text(value).size(size).color(color)]
      .spacing(2)
      .align_x(Alignment::Center);

    if let Some(format_2) = options.and_then(|o| o.str("format-2")) {
      let color_2 = options
        .and_then(|o| o.str("color-2"))
        .and_then(|name| theme.color(name))
        .unwrap_or(theme.subtext);

      content = content.push(
        text(format_local_time(format_2, ""))
          .size(label_size)
          .color(color_2),
      );
    } else if let Some(label) = options.and_then(|o| o.str("label")) {
      content = content.push(
        text(label.to_string())
          .size(label_size)
          .color(theme.subtext),
      );
    }

    content.into()
  }
}

// `cover`, `cover-size`, `show-artist`, `controls`, `max-length`
pub struct NowplayingWidget;

impl Renderable for NowplayingWidget {
  fn view<'a>(
    &self,
    config: &'a Config,
    store: &'a Store,
    id: IcedId,
    data: &'a dyn Any,
  ) -> Element<'a, ItemMessage> {
    self.view_with_options(config, store, id, data, None)
  }

  fn initialize_with_options(
    &self,
    _config: &Config,
    store: &mut Store,
    _options: Option<&ComponentOptions>,
  ) -> Box<dyn Any + Send> {
    #[cfg(feature = "audio")]
    {
      slowshell_services::audio::ensure(store);
    }

    #[cfg(not(feature = "audio"))]
    {
      let _ = store;
    }

    Box::new(())
  }

  fn events(&self, _store: &Store) -> Vec<EventFilter> {
    vec![EventFilter::Named(AUDIO_CHANGED.into())]
  }

  fn on_event(
    &mut self,
    _config: &Config,
    _store: &mut Store,
    event: &ListenerAction,
  ) -> Option<ItemEffect> {
    match event {
      ListenerAction::Signal { name, fd } if &**name == AUDIO_CHANGED => {
        slowshell_services::util::drain_signal_fd(*fd);
        Some(ItemEffect::Redraw)
      }
      ListenerAction::Named(name) if &**name == AUDIO_CHANGED => Some(ItemEffect::Redraw),
      _ => None,
    }
  }

  fn view_with_options<'a>(
    &self,
    config: &'a Config,
    store: &'a Store,
    _id: IcedId,
    _data: &'a dyn Any,
    options: Option<&ComponentOptions>,
  ) -> Element<'a, ItemMessage> {
    let theme = config.palette();

    let Some(shared) = store.borrow::<SharedAudioState>() else {
      return placeholder(config, "Audio unavailable");
    };

    let player = shared
      .player
      .lock()
      .unwrap_or_else(|e| e.into_inner())
      .clone();

    let Some(player) = player else {
      return placeholder(config, "Nothing playing");
    };

    let show_cover = options.and_then(|o| o.bool("cover")).unwrap_or(true);
    let cover_size = options
      .and_then(|o| o.int("cover-size"))
      .unwrap_or(72)
      .clamp(24, 256) as f32;
    let show_artist = options.and_then(|o| o.bool("show-artist")).unwrap_or(true);
    let show_controls = options.and_then(|o| o.bool("controls")).unwrap_or(true);
    let max_length = options
      .and_then(|o| o.int("max-length"))
      .unwrap_or(32)
      .clamp(4, 200) as usize;

    let cover = if show_cover {
      player.art_url.as_deref().and_then(mpris_cover_handle)
    } else {
      None
    };

    let mut lines = column![].spacing(2);

    if !player.title.is_empty() {
      lines = lines.push(
        text(truncate(&player.title, max_length))
          .size(14)
          .color(theme.text),
      );
    }

    if show_artist && !player.artist.is_empty() {
      lines = lines.push(
        text(truncate(&player.artist, max_length))
          .size(12)
          .color(theme.subtext),
      );
    }

    let media: Element<'a, ItemMessage> = match cover {
      Some(handle) => row![
        image(handle)
          .width(Length::Fixed(cover_size))
          .height(Length::Fixed(cover_size))
          .border_radius(8.0),
        lines,
      ]
      .spacing(10)
      .align_y(Alignment::Center)
      .into(),
      None => lines.into(),
    };

    let mut content = column![media]
      .spacing(8)
      .align_x(Alignment::Center)
      .width(Length::Fill);

    if show_controls {
      let previous_color = if player.can_go_previous {
        theme.text
      } else {
        theme.subtext
      };
      let next_color = if player.can_go_next {
        theme.text
      } else {
        theme.subtext
      };
      let play_icon = if player.playback_status == "Playing" {
        "media-playback-pause-symbolic"
      } else {
        "media-playback-start-symbolic"
      };

      let controls = row![
        audio_button(
          &shared,
          "media-skip-backward-symbolic",
          14,
          previous_color,
          AudioCmd::Previous,
        ),
        audio_button(&shared, play_icon, 18, theme.primary, AudioCmd::PlayPause),
        audio_button(
          &shared,
          "media-skip-forward-symbolic",
          14,
          next_color,
          AudioCmd::Next,
        ),
      ]
      .spacing(12)
      .align_y(Alignment::Center);

      content = content.push(
        container(controls)
          .align_x(Alignment::Center)
          .width(Length::Fill),
      );
    }

    content.into()
  }
}

// `interval`, `processes`, `max-processes`, `temp`.
#[derive(Default)]
pub struct SysmonWidget {
  acquired: std::sync::atomic::AtomicBool,
  timer_fd: std::sync::Mutex<Option<i32>>,
}

const SYSMON_TICK: &str = "widgets/sysmon.tick";

impl Renderable for SysmonWidget {
  fn view<'a>(
    &self,
    config: &'a Config,
    store: &'a Store,
    id: IcedId,
    data: &'a dyn Any,
  ) -> Element<'a, ItemMessage> {
    self.view_with_options(config, store, id, data, None)
  }

  fn initialize_with_options(
    &self,
    _config: &Config,
    store: &mut Store,
    options: Option<&ComponentOptions>,
  ) -> Box<dyn Any + Send> {
    let interval = options
      .and_then(|o| o.int("interval"))
      .unwrap_or(5)
      .clamp(1, 3600) as u64;

    slowshell_services::system::ensure(store, Duration::from_secs(interval));

    if options.and_then(|o| o.bool("processes")) == Some(true)
      && !self
        .acquired
        .swap(true, std::sync::atomic::Ordering::Relaxed)
    {
      set_sample_processes(store, true);
    }

    if let Some(handle) = store.borrow::<FdHandle>() {
      replace_widget_timer(
        &self.timer_fd,
        handle,
        Duration::from_secs(interval),
        SYSMON_TICK,
      );
    }

    Box::new(())
  }

  fn events(&self, _store: &Store) -> Vec<EventFilter> {
    vec![EventFilter::Named(SYSMON_TICK.into())]
  }

  fn on_event(
    &mut self,
    _config: &Config,
    _store: &mut Store,
    event: &ListenerAction,
  ) -> Option<ItemEffect> {
    match event {
      ListenerAction::Timer { name, .. } if &**name == SYSMON_TICK => Some(ItemEffect::Redraw),
      ListenerAction::Named(name) if &**name == SYSMON_TICK => Some(ItemEffect::Redraw),
      _ => None,
    }
  }

  fn close(&mut self, store: &mut Store) {
    stop_widget_timer(&self.timer_fd, store);
    if self
      .acquired
      .swap(false, std::sync::atomic::Ordering::Relaxed)
    {
      set_sample_processes(store, false);
    }
  }

  fn view_with_options<'a>(
    &self,
    config: &'a Config,
    store: &'a Store,
    _id: IcedId,
    _data: &'a dyn Any,
    options: Option<&ComponentOptions>,
  ) -> Element<'a, ItemMessage> {
    let options = SystemMonOptions {
      show_processes: options.and_then(|o| o.bool("processes")).unwrap_or(false),
      max_processes: options
        .and_then(|o| o.int("max-processes"))
        .unwrap_or(8)
        .clamp(1, 64) as usize,
      show_temp: options.and_then(|o| o.bool("temp")).unwrap_or(true),
    };

    render_system_mon_widget(config, store, options)
  }
}

fn audio_button(
  shared: &SharedAudioState,
  icon: &'static str,
  size: u16,
  color: Color,
  command: AudioCmd,
) -> Element<'static, ItemMessage> {
  let cmd_tx = shared.cmd_tx.clone();

  clickable(
    Icon::new(icon).size(size).color(color).into(),
    move |_, _, _| {
      let _ = cmd_tx.send(command.clone());
      None
    },
  )
}

fn placeholder<'a>(config: &'a Config, message: &str) -> Element<'a, ItemMessage> {
  container(
    text(message.to_string())
      .size(13)
      .color(config.palette().subtext),
  )
  .width(Length::Fill)
  .height(Length::Fill)
  .align_x(Alignment::Center)
  .align_y(Alignment::Center)
  .into()
}

#[cfg(test)]
mod tests {
  use super::format_local_time;

  #[test]
  fn format_local_time_falls_back_on_invalid_format() {
    assert!(!format_local_time("%Q", "%H:%M").is_empty());
    assert_eq!(format_local_time("%Q", ""), "");
  }
}
