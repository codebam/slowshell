use std::sync::{
  Arc, OnceLock,
  atomic::{AtomicU32, Ordering},
};

use abi_stable::{
  sabi_trait::TD_Opaque,
  std_types::{RBox, ROption, RStr, RString, RVec},
};
use slowshell_commons::notifications::{NotificationImage, NotificationItem};
use slowshell_config::style::new_default_style;
use slowshell_core::{
  ActionDispatcher, ErasedEntry, StoreKey,
  listeners::{CompositorEvent, ListenerAction},
  types::PayloadBuilderRegistry,
};
use slowshell_plugin_abi::{
  AudioState, BluetoothState, Color, ComponentFactoryBox, CompositorFactoryBox, CompositorState,
  ConfigParserBox, DesktopItemFactoryBox, ErasedRef, ErasedValue, Host, Host_TO, NetworkState,
  Notification, PayloadBox, PayloadFactoryBox, PayloadParserBox, PowerState,
  QuickSettingsFactoryBox, RenderableFactoryBox, ServiceFactoryBox, SpotlightFactoryBox,
  StoreCallbackBox, SystemState, Theme, TrayState, TypeKey,
};

use crate::{
  services,
  state::{
    Pending, current_options, current_plugin, current_store, current_store_mut, plugin_configs,
    record_fd, record_redraw, record_timer, set_current_compositor_state,
  },
};

static NEXT_NOTIFICATION_ID: AtomicU32 = AtomicU32::new(1_000_000);

struct HostImpl;

pub(crate) fn host() -> &'static Host_TO<RBox<()>> {
  static HOST: OnceLock<Host_TO<RBox<()>>> = OnceLock::new();
  HOST.get_or_init(|| Host_TO::from_value(HostImpl, TD_Opaque))
}

fn plugin_id() -> String {
  current_plugin().unwrap_or_else(|| "?".to_owned())
}

fn config_value(key: &str) -> Option<String> {
  let plugin_id = current_plugin()?;
  plugin_configs()
    .lock()
    .unwrap()
    .get(&plugin_id)
    .and_then(|block| block.get(key))
    .cloned()
}

fn to_core_key(key: TypeKey) -> StoreKey {
  StoreKey {
    type_name: key.name.as_str(),
    size: key.size,
    align: key.align,
  }
}

fn resolve_dispatcher_and_builders()
-> Option<(ActionDispatcher, Option<Arc<PayloadBuilderRegistry>>)> {
  if let Some(store) = current_store() {
    let dispatcher = store.borrow::<ActionDispatcher>().cloned()?;
    let builders = store.borrow::<Arc<PayloadBuilderRegistry>>().cloned();
    return Some((dispatcher, builders));
  }

  if let Some(entry) = crate::state::current_dispatcher_and_builders() {
    return Some(entry);
  }

  crate::service::current_dispatcher().map(|dispatcher| {
    let builders = crate::service::current_builders();
    (dispatcher, builders)
  })
}

impl Host for HostImpl {
  fn log(&self, _level: i32, message: RString) {
    eprintln!("[plugin:{}] {message}", plugin_id());
  }

  fn plugin_error(&self, code: u32, message: RString) {
    crate::state::record_plugin_error(&plugin_id(), code, &message);
  }

  fn option_str(&self, key: RStr<'_>) -> ROption<RString> {
    current_options()
      .and_then(|options| options.str(&*key))
      .map(RString::from)
      .map_or(ROption::RNone, ROption::RSome)
  }

  fn option_f64(&self, key: RStr<'_>) -> ROption<f64> {
    current_options()
      .and_then(|options| options.number(&*key))
      .map(|value| value as f64)
      .map_or(ROption::RNone, ROption::RSome)
  }

  fn option_i64(&self, key: RStr<'_>) -> ROption<i64> {
    current_options()
      .and_then(|options| options.int(&*key))
      .map(|value| value as i64)
      .map_or(ROption::RNone, ROption::RSome)
  }

  fn option_bool(&self, key: RStr<'_>) -> ROption<bool> {
    current_options()
      .and_then(|options| options.bool(&*key))
      .map_or(ROption::RNone, ROption::RSome)
  }

  fn config_str(&self, key: RStr<'_>) -> ROption<RString> {
    match config_value(key.as_str()) {
      Some(value) => ROption::RSome(RString::from(value)),
      None => ROption::RNone,
    }
  }

  fn config_f64(&self, key: RStr<'_>) -> ROption<f64> {
    config_value(&key)
      .and_then(|value| value.parse().ok())
      .map_or(ROption::RNone, ROption::RSome)
  }

  fn config_i64(&self, key: RStr<'_>) -> ROption<i64> {
    config_value(&key)
      .and_then(|value| value.parse().ok())
      .map_or(ROption::RNone, ROption::RSome)
  }

  fn config_bool(&self, key: RStr<'_>) -> ROption<bool> {
    config_value(&key)
      .and_then(|value| value.parse().ok())
      .map_or(ROption::RNone, ROption::RSome)
  }

  fn set_interval(&self, millis: u32, repeating: bool, tag: u32) -> i32 {
    record_timer(millis, repeating, tag);
    0
  }

  fn register_fd(&self, fd: i32, action: u32) -> i32 {
    if fd < 0 {
      return -1;
    }
    record_fd(fd, action);
    0
  }

  fn request_redraw(&self, _window: u64) {
    record_redraw();
  }

  fn compositor_state(&self) -> ROption<CompositorState> {
    services::compositor_state().map_or(ROption::RNone, ROption::RSome)
  }

  fn set_compositor_state(&self, state: CompositorState) {
    set_current_compositor_state(services::convert_compositor_state(&state));
  }

  fn compositor_register_fd(&self, fd: i32, flags: u32) -> i32 {
    if fd < 0 {
      return -1;
    }
    let Some(listeners) = crate::state::current_listeners() else {
      return -1;
    };
    let listeners = unsafe { &mut *listeners };

    let flags = if flags == 0 {
      nix::sys::epoll::EpollFlags::EPOLLIN | nix::sys::epoll::EpollFlags::EPOLLET
    } else {
      let mut mapped = nix::sys::epoll::EpollFlags::empty();
      if flags & 1 != 0 {
        mapped |= nix::sys::epoll::EpollFlags::EPOLLIN;
      }
      if flags & 2 != 0 {
        mapped |= nix::sys::epoll::EpollFlags::EPOLLET;
      }
      mapped
    };

    listeners.flag(fd, flags);
    listeners.action(fd, ListenerAction::UpdateCompositor(CompositorEvent::ALL));
    0
  }

  fn audio_state(&self) -> ROption<AudioState> {
    services::audio_state().map_or(ROption::RNone, ROption::RSome)
  }

  fn bluetooth_state(&self) -> ROption<BluetoothState> {
    services::bluetooth_state().map_or(ROption::RNone, ROption::RSome)
  }

  fn network_state(&self) -> ROption<NetworkState> {
    services::network_state().map_or(ROption::RNone, ROption::RSome)
  }

  fn system_state(&self) -> ROption<SystemState> {
    services::system_state().map_or(ROption::RNone, ROption::RSome)
  }

  fn tray_state(&self) -> ROption<TrayState> {
    services::tray_state().map_or(ROption::RNone, ROption::RSome)
  }

  fn power_state(&self) -> ROption<PowerState> {
    services::power_state().map_or(ROption::RNone, ROption::RSome)
  }

  fn style_number(&self, classes: RStr<'_>, property: RStr<'_>) -> ROption<f32> {
    services::style_number(classes.as_str(), property.as_str())
      .map_or(ROption::RNone, ROption::RSome)
  }

  fn style_bool(&self, classes: RStr<'_>, property: RStr<'_>) -> ROption<bool> {
    services::style_bool(classes.as_str(), property.as_str()).map_or(ROption::RNone, ROption::RSome)
  }

  fn style_color(&self, classes: RStr<'_>, property: RStr<'_>) -> ROption<Color> {
    services::style_color(classes.as_str(), property.as_str())
      .map_or(ROption::RNone, ROption::RSome)
  }

  fn theme(&self) -> Theme {
    services::theme()
  }

  fn register_style(&self, css: RStr<'_>) -> i32 {
    new_default_style(css.as_str());
    let plugin_id = plugin_id();
    crate::state::contribute(&plugin_id, |contributions| {
      contributions.styles.push(css.to_string());
    });
    0
  }

  fn dispatch(&self, command: RStr<'_>) -> bool {
    let Some(tokens) = slowshell_core::types::split_args(command.as_str()) else {
      return false;
    };
    let Some((name, args)) = tokens.split_first() else {
      return false;
    };
    let Some((dispatcher, builders)) = resolve_dispatcher_and_builders() else {
      return false;
    };

    if let Some(payload) = builders
      .as_deref()
      .and_then(|registry| registry.build(name, args))
    {
      return dispatcher.dispatch_payload(name, Some(payload));
    }

    dispatcher.dispatch(name)
  }

  fn persistence_get(&self, key: RStr<'_>) -> ROption<RString> {
    let plugin_id = plugin_id();
    let value = crate::state::with_plugin_persistence(&plugin_id, |map| map.get(&*key).cloned());
    value.map_or(ROption::RNone, |value| ROption::RSome(RString::from(value)))
  }

  fn persistence_set(&self, key: RStr<'_>, value: RStr<'_>) -> bool {
    let plugin_id = plugin_id();
    crate::state::mutate_and_flush_plugin_persistence(&plugin_id, |map| {
      map.insert(key.to_string(), value.to_string());
    })
  }

  fn persistence_remove(&self, key: RStr<'_>) -> bool {
    let plugin_id = plugin_id();
    crate::state::mutate_and_flush_plugin_persistence(&plugin_id, |map| {
      map.remove(&*key);
    })
  }

  fn notify(&self, notification: Notification) -> ROption<u32> {
    let Some(shared) = crate::state::current_notifications() else {
      return ROption::RNone;
    };

    let plugin_id = current_plugin();
    let app_name = notification
      .app_name
      .clone()
      .into_option()
      .map(|name| name.to_string())
      .or_else(|| plugin_id.clone())
      .unwrap_or_else(|| "Plugin".to_owned());
    let app_icon = notification
      .app_icon
      .clone()
      .into_option()
      .map(|icon| icon.to_string());

    let actions = notification
      .actions
      .iter()
      .map(|action| (action.command.to_string(), action.label.to_string()))
      .collect::<Vec<_>>();

    let image = app_icon.as_deref().and_then(|icon| {
      let path = std::path::PathBuf::from(icon.strip_prefix("file://").unwrap_or(icon));
      path.is_absolute().then_some(NotificationImage::Path(path))
    });

    let id = NEXT_NOTIFICATION_ID.fetch_add(1, Ordering::Relaxed);
    let item = NotificationItem {
      id,
      app_name,
      app_icon,
      image,
      summary: notification.summary.to_string(),
      body: notification.body.to_string(),
      actions,
      urgency: notification.urgency,
      created_at: std::time::Instant::now(),
      plugin: plugin_id,
    };

    let timeout = if notification.timeout_ms < 0 {
      5000
    } else {
      notification.timeout_ms as u64
    };
    shared.push(item, timeout);

    ROption::RSome(id)
  }

  fn store_insert(&self, key: TypeKey, value: ErasedValue) -> bool {
    if key != value.key || value.ptr.is_null() {
      return false;
    }

    let Some(store) = current_store_mut() else {
      return false;
    };

    let entry = ErasedEntry {
      key: to_core_key(key),
      ptr: value.ptr,
      drop_fn: value.drop_fn,
    };
    std::mem::forget(value);

    let inserted = unsafe { (*store).erased_insert(entry) };
    if inserted {
      crate::store::notify(key);
    }
    inserted
  }

  fn store_get<'a>(
    &self,
    _ctx: &slowshell_plugin_abi::Context<'a>,
    key: TypeKey,
  ) -> ROption<ErasedRef<'a>> {
    let Some(store) = current_store() else {
      return ROption::RNone;
    };
    match store.erased_get(to_core_key(key)) {
      Some(ptr) => ROption::RSome(ErasedRef::new(key, ptr)),
      None => ROption::RNone,
    }
  }

  fn store_remove(&self, key: TypeKey) -> ROption<ErasedValue> {
    let Some(store) = current_store_mut() else {
      return ROption::RNone;
    };
    let entry = unsafe { (*store).erased_remove(to_core_key(key)) };
    match entry {
      Some(entry) => {
        let value = ErasedValue {
          key,
          ptr: entry.ptr,
          drop_fn: entry.drop_fn,
        };
        std::mem::forget(entry);
        crate::store::notify(key);
        ROption::RSome(value)
      }
      None => ROption::RNone,
    }
  }

  fn store_contains(&self, key: TypeKey) -> bool {
    current_store().is_some_and(|store| store.erased_contains(to_core_key(key)))
  }

  fn store_subscribe(&self, key: TypeKey, callback: StoreCallbackBox) {
    crate::store::subscribe(key, current_plugin().unwrap_or_default(), callback);
  }

  fn register_component(&self, name: RString, factory: ComponentFactoryBox) {
    crate::state::PENDING.with(|pending| {
      pending.borrow_mut().push(Pending::Component {
        name: name.to_string(),
        factory,
      });
    });
  }

  fn register_renderable(&self, name: RString, factory: RenderableFactoryBox) {
    crate::state::PENDING.with(|pending| {
      pending.borrow_mut().push(Pending::Renderable {
        name: name.to_string(),
        factory,
      });
    });
  }

  fn register_payload(&self, command: RString, factory: PayloadFactoryBox) {
    crate::state::PENDING.with(|pending| {
      pending.borrow_mut().push(Pending::Payload {
        command: command.to_string(),
        factory,
      });
    });
  }

  fn register_desktop_item(&self, name: RString, factory: DesktopItemFactoryBox) {
    crate::state::PENDING.with(|pending| {
      pending.borrow_mut().push(Pending::DesktopItem {
        name: name.to_string(),
        factory,
      });
    });
  }

  fn register_desktop_item_deployer(
    &self,
    name: RString,
    factory: slowshell_plugin_abi::DeployableDesktopItemFactoryBox,
  ) {
    crate::state::PENDING.with(|pending| {
      pending.borrow_mut().push(Pending::DesktopItemDeployer {
        name: name.to_string(),
        factory,
      });
    });
  }

  fn register_compositor(&self, name: RString, factory: CompositorFactoryBox) {
    crate::state::PENDING.with(|pending| {
      pending.borrow_mut().push(Pending::Compositor {
        name: name.to_string(),
        factory,
      });
    });
  }

  fn register_spotlight(&self, name: RString, factory: SpotlightFactoryBox) {
    crate::state::PENDING.with(|pending| {
      pending.borrow_mut().push(Pending::Spotlight {
        name: name.to_string(),
        factory,
      });
    });
  }

  fn register_quick_settings(&self, name: RString, factory: QuickSettingsFactoryBox) {
    crate::state::PENDING.with(|pending| {
      pending.borrow_mut().push(Pending::QuickSettings {
        name: name.to_string(),
        factory,
      });
    });
  }

  fn register_config_parser(&self, name: RString, parser: ConfigParserBox) {
    crate::state::PENDING.with(|pending| {
      pending.borrow_mut().push(Pending::ConfigParser {
        name: name.to_string(),
        parser,
      });
    });
  }

  fn register_service(&self, name: RString, factory: ServiceFactoryBox, autostart: bool) {
    crate::state::PENDING.with(|pending| {
      pending.borrow_mut().push(Pending::Service {
        name: name.to_string(),
        factory,
        autostart,
      });
    });
  }

  fn register_foreground_service(
    &self,
    name: RString,
    factory: slowshell_plugin_abi::ForegroundServiceFactoryBox,
  ) {
    crate::state::PENDING.with(|pending| {
      pending.borrow_mut().push(Pending::ForegroundService {
        name: name.to_string(),
        factory,
      });
    });
  }

  fn service_start(&self, name: RStr<'_>) -> bool {
    crate::service::start(name.as_str())
  }

  fn service_stop(&self, name: RStr<'_>) -> bool {
    crate::service::stop(name.as_str())
  }

  fn service_running(&self, name: RStr<'_>) -> bool {
    crate::service::is_running(name.as_str())
  }

  fn service_send(&self, name: RStr<'_>, message: RStr<'_>) -> bool {
    crate::service::send(name.as_str(), message.as_str())
  }

  fn service_notify(&self) -> bool {
    crate::service::notify_current()
  }

  fn service_sleep(&self, millis: u64) -> bool {
    crate::service::sleep(millis)
  }

  fn service_stopping(&self) -> bool {
    crate::service::stopping()
  }

  fn service_recv(&self, timeout_millis: u32) -> ROption<RString> {
    crate::service::recv(timeout_millis).map_or(ROption::RNone, |message| {
      ROption::RSome(RString::from(message))
    })
  }

  fn register_command(&self, name: RString, title: RString, description: RString) {
    crate::state::PENDING.with(|pending| {
      pending.borrow_mut().push(Pending::Command {
        name: name.to_string(),
        title: Some(title.to_string()),
        description: if description.is_empty() {
          None
        } else {
          Some(description.to_string())
        },
      });
    });
  }

  fn register_payload_parser(&self, commands: RVec<RString>, parser: PayloadParserBox) {
    crate::state::PENDING.with(|pending| {
      pending.borrow_mut().push(Pending::PayloadParser {
        commands: commands.iter().map(|command| command.to_string()).collect(),
        parser,
      });
    });
  }

  fn store_touch(&self, key: TypeKey) -> bool {
    crate::store::notify(key)
  }

  fn canvas(&self, width: u32, height: u32) -> ROption<slowshell_plugin_abi::CanvasRef> {
    match crate::state::canvas_alloc(width, height) {
      Some((ptr, len, id)) => ROption::RSome(slowshell_plugin_abi::CanvasRef { ptr, len, id }),
      None => ROption::RNone,
    }
  }

  fn dispatch_payload(&self, name: RStr<'_>, payload: PayloadBox) -> bool {
    let payload = slowshell_core::types::PayloadBox::new(payload);
    let Some((dispatcher, _)) = resolve_dispatcher_and_builders() else {
      return false;
    };
    dispatcher.dispatch_payload(name.as_str(), Some(payload))
  }

  fn notch_set_status(
    &self,
    name: RString,
    status: abi_stable::std_types::ROption<slowshell_plugin_abi::NotchStatus>,
  ) {
    match status {
      abi_stable::std_types::ROption::RSome(status) => {
        let status = match status {
          slowshell_plugin_abi::NotchStatus::Icon(icon) => {
            slowshell_commons::notch::NotchStatus::Icon(icon.to_string())
          }
          slowshell_plugin_abi::NotchStatus::Text(text) => {
            slowshell_commons::notch::NotchStatus::Text(text.to_string())
          }
          slowshell_plugin_abi::NotchStatus::IconText(icon, text) => {
            slowshell_commons::notch::NotchStatus::IconText(icon.to_string(), text.to_string())
          }
          slowshell_plugin_abi::NotchStatus::Service(name, service) => {
            slowshell_commons::notch::shared().service(
              name.as_str(),
              crate::service::PluginNotchServiceStarter(name.clone(), service),
            );
            return;
          }
        };
        slowshell_commons::notch::shared().update_status(name.to_string(), status);
      }
      abi_stable::std_types::ROption::RNone => {
        slowshell_commons::notch::shared().remove_status(name.as_str());
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use slowshell_core::{
    Store,
    listeners::ListenerAction,
    message::Message,
    types::{PayloadBox as CorePayloadBox, PayloadBuilder, PayloadBuilderArgs},
  };

  #[test]
  fn store_insert_validates_key_and_mutability() {
    let mut store = Store::new();
    let host_impl = HostImpl;

    {
      let _shared = crate::state::store_scope(&store);
      assert!(!host_impl.store_insert(TypeKey::of::<u32>(), ErasedValue::new(10u32)));
    }

    {
      let _mut_scope = crate::state::store_scope_mut(&mut store);
      assert!(!host_impl.store_insert(TypeKey::of::<u64>(), ErasedValue::new(10u32)));
      assert!(host_impl.store_insert(TypeKey::of::<u32>(), ErasedValue::new(42u32)));
    }

    let got = store.erased_get(to_core_key(TypeKey::of::<u32>()));
    assert!(got.is_some());
  }

  #[test]
  fn dispatch_splits_command_args_and_runs_payload_builders() {
    fn build(_: &str, args: PayloadBuilderArgs) -> Option<CorePayloadBox> {
      args
        .as_map()
        .get("v")
        .copied()
        .map(|s| CorePayloadBox::new(s.to_owned()))
    }

    let (tx, mut rx) = futures_channel::mpsc::unbounded();
    let mut registry = PayloadBuilderRegistry::new();
    registry.register(PayloadBuilder {
      commands: &["demo.cmd"],
      build,
    });

    let mut store = Store::new();
    store.insert(ActionDispatcher(tx));
    store.insert(Arc::new(registry));

    let _scope = crate::state::store_scope(&store);
    let host_impl = HostImpl;

    assert!(host_impl.dispatch(RStr::from_str("demo.cmd v=hello")));
    match rx.try_recv().unwrap() {
      Message::FdUpdate(ListenerAction::Payload { name, payload }) => {
        assert_eq!(&*name, "demo.cmd");
        assert_eq!(
          payload
            .as_ref()
            .and_then(|p| p.as_this::<String>())
            .map(String::as_str),
          Some("hello")
        );
      }
      other => panic!("unexpected message: {other:?}"),
    }

    assert!(host_impl.dispatch(RStr::from_str("plain.cmd")));
    match rx.try_recv().unwrap() {
      Message::FdUpdate(ListenerAction::Payload { name, payload }) => {
        assert_eq!(&*name, "plain.cmd");
        assert!(payload.is_none());
      }
      other => panic!("unexpected message: {other:?}"),
    }

    assert!(!host_impl.dispatch(RStr::from_str("demo.cmd \"unterminated")));
  }
}
