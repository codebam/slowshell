use std::{
  sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
  },
  time::Duration,
};

use iced::{
  Element, Length,
  widget::{column, container},
};
use iced_exwlshell::reexport::IcedId;
use slowshell_config::Config;
use slowshell_core::{
  Store,
  listeners::{FdHandle, ListenerAction},
  message::{EventFilter, ItemEffect, ItemMessage},
};
use slowshell_popups::PopupSettings;
use slowshell_widgets::{
  Backdrop, Renderable, SizedPopup, SystemMonOptions, render_system_mon_widget,
  set_sample_processes,
};

const TICK: &str = "component/system-mon.tick";

#[derive(Default)]
pub struct SystemMonRenderable {
  acquired: AtomicBool,
  timer_fd: Arc<Mutex<Option<i32>>>,
}

impl Renderable for SystemMonRenderable {
  fn events(&self, _store: &Store) -> Vec<EventFilter> {
    vec![EventFilter::Named(TICK.into())]
  }

  fn initialize(&self, _config: &Config, store: &mut Store) -> Box<dyn std::any::Any + Send> {
    if store
      .borrow::<slowshell_commons::system::SharedSystemState>()
      .is_some()
      && !self.acquired.swap(true, Ordering::Relaxed)
    {
      set_sample_processes(store, true);
    }
    if let Ok(mut timer) = self.timer_fd.lock()
      && timer.is_none()
      && let Some(handle) = store.borrow::<FdHandle>()
      && let Ok(fd) = handle.set_named_interval(Duration::from_secs(1), TICK)
    {
      *timer = Some(fd);
    }
    Box::new(())
  }

  fn close(&mut self, store: &mut Store) {
    if self.acquired.swap(false, Ordering::Relaxed) {
      set_sample_processes(store, false);
    }
    if let Ok(mut timer) = self.timer_fd.lock()
      && let (Some(fd), Some(handle)) = (timer.take(), store.borrow::<FdHandle>())
    {
      handle.stop_timer(fd);
    }
  }

  fn on_event(
    &mut self,
    _config: &Config,
    _store: &mut Store,
    event: &ListenerAction,
  ) -> Option<ItemEffect> {
    match event {
      ListenerAction::Timer { name, .. } if &**name == TICK => Some(ItemEffect::Redraw),
      ListenerAction::Named(name) if &**name == TICK => Some(ItemEffect::Redraw),
      ListenerAction::Signal { name, fd } if &**name == TICK => {
        slowshell_core::listeners::drain_fd(*fd);
        Some(ItemEffect::Redraw)
      }
      _ => None,
    }
  }

  fn view<'a>(
    &self,
    config: &'a Config,
    store: &'a Store,
    id: IcedId,
    data: &'a dyn std::any::Any,
  ) -> Element<'a, ItemMessage> {
    let data = data.downcast_ref::<PopupSettings>().unwrap();

    let header = config.text("System Monitor", &["menu", "text-header"]);

    let options = SystemMonOptions {
      show_processes: true,
      max_processes: 10,
      show_temp: true,
    };

    let widget = render_system_mon_widget(config, store, options);

    let body = column![header, widget,]
      .spacing(config.sizing(&["menu"]).gap)
      .width(Length::Fixed(
        config
          .computed(&["menu", "list", "large"])
          .length("list-large-width")
          .unwrap_or(320.0),
      ));

    let inner_padding = config.sizing(&["menu", "inner"]).padding();
    let popup_style = config.container_cached(&["menu"]);

    SizedPopup::new(container(
      container(body).padding(inner_padding).style(popup_style),
    ))
    .with_width(280.)
    .with_backdrop(Backdrop::transparent().with_close_on_click(true))
    .with_position(data.position.0.get(store), data.position.1.get(store))
    .with_panel_edge(data.panel_edge)
    .with_panel_insets(store, data.monitor.as_deref())
    .with_on_close(ItemMessage::Effect(id, ItemEffect::Hide))
    .into()
  }
}
