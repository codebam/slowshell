use std::{
  any::Any,
  cell::RefCell,
  sync::{Arc, Mutex},
};

use iced::Element;
use iced_exwlshell::reexport::IcedId;
use slowshell_commons::popups::PopupSettings;
use slowshell_config::Config;
use slowshell_core::{
  Store,
  listeners::ListenerAction,
  message::{ItemEffect, ItemMessage},
  types::Ustr,
};
use slowshell_plugin_abi::{
  Context, ItemEffect as AbiEffect, RenderableObjectBox, RenderableSettings,
};
use slowshell_widgets::{Backdrop, ComponentOptions, Renderable, SizedPopup};

use crate::{
  events::{effect_from_abi, filters_to_core, message_to_abi},
  host::host,
  render::{RenderCtx, render_nodes},
  state::{
    PluginScope, ScopedConfig, ScopedOptions, notifications_scope, store_scope, store_scope_mut,
    with_plugin_calls,
  },
  surface::SurfaceRuntime,
};

pub(crate) struct PluginRenderable {
  plugin_id: String,
  inner: RefCell<RenderableObjectBox>,
  options: Mutex<Option<Arc<ComponentOptions>>>,
  runtime: Mutex<SurfaceRuntime>,
}

impl PluginRenderable {
  pub(crate) fn new(plugin_id: String, inner: RenderableObjectBox) -> Self {
    Self {
      plugin_id,
      inner: RefCell::new(inner),
      options: Mutex::new(None),
      runtime: Mutex::new(SurfaceRuntime::new("renderable")),
    }
  }

  fn settings(&self) -> RenderableSettings {
    self.inner.borrow().settings()
  }

  fn event_name(&self) -> Ustr {
    self.runtime.lock().unwrap().event_name().clone()
  }

  fn set_options(&self, options: Option<&ComponentOptions>) {
    if let Ok(mut guard) = self.options.lock() {
      *guard = options.map(|options| Arc::new(options.clone()));
    }
  }

  fn take_options(&self) -> Option<Arc<ComponentOptions>> {
    self.options.lock().ok().and_then(|guard| guard.clone())
  }

  fn apply_calls(&self, store: &mut Store, calls: crate::state::PluginCalls) -> bool {
    self.runtime.lock().unwrap().apply_calls(store, calls)
  }
}

impl Renderable for PluginRenderable {
  fn events(&self, _store: &Store) -> Vec<slowshell_core::message::EventFilter> {
    let event_name = self.event_name();
    filters_to_core(&self.inner.borrow().events(), &event_name)
  }

  fn on_event(
    &mut self,
    config: &Config,
    store: &mut Store,
    event: &ListenerAction,
  ) -> Option<ItemEffect> {
    let (abi_event, targeted) = self.runtime.lock().unwrap().resolve_event(event);

    let (effect, calls) = {
      let _plugin_scope = PluginScope::enter(&self.plugin_id);
      let _config_scope = ScopedConfig::current(config);
      let _notifications_scope = notifications_scope(store);
      let _store_scope = store_scope_mut(store);
      let options = self.take_options();
      let _options_scope = ScopedOptions::current(options.as_deref());

      let ctx = Context::new(host());
      with_plugin_calls(|| self.inner.borrow_mut().on_event(&ctx, &abi_event))
    };

    let redraw = self.apply_calls(store, calls);
    if effect == AbiEffect::Subscribe {
      return Some(ItemEffect::Subscribe(self.events(store)));
    }
    let mut effect = effect_from_abi(effect);
    if effect == ItemEffect::None && (targeted || redraw) {
      effect = ItemEffect::Redraw;
    }
    Some(effect)
  }

  fn initialize_with_options(
    &self,
    config: &Config,
    store: &mut Store,
    options: Option<&ComponentOptions>,
  ) -> Box<dyn Any + Send> {
    self.set_options(options);
    let options = self.take_options();

    let _options_scope = ScopedOptions::current(options.as_deref());

    self.initialize(config, store)
  }

  fn initialize(&self, config: &Config, store: &mut Store) -> Box<dyn Any + Send> {
    let (_, calls) = {
      let _plugin_scope = PluginScope::enter(&self.plugin_id);
      let _config_scope = ScopedConfig::current(config);
      let _notifications_scope = notifications_scope(store);
      let _store_scope = store_scope_mut(store);

      let ctx = Context::new(host());
      with_plugin_calls(|| {
        self.inner.borrow_mut().initialize(&ctx);
      })
    };
    self.apply_calls(store, calls);
    Box::new(())
  }

  fn update(&mut self, config: &Config, store: &mut Store, _data: &dyn Any) -> Option<ItemEffect> {
    let (effect, calls) = {
      let _plugin_scope = PluginScope::enter(&self.plugin_id);
      let _config_scope = ScopedConfig::current(config);
      let _notifications_scope = notifications_scope(store);
      let _store_scope = store_scope_mut(store);
      let options = self.take_options();
      let _options_scope = ScopedOptions::current(options.as_deref());

      let ctx = Context::new(host());
      with_plugin_calls(|| self.inner.borrow_mut().update(&ctx))
    };

    let redraw = self.apply_calls(store, calls);
    if effect == AbiEffect::Subscribe {
      return Some(ItemEffect::Subscribe(self.events(store)));
    }
    let mut effect = effect_from_abi(effect);
    if effect == ItemEffect::None && redraw {
      effect = ItemEffect::Redraw;
    }
    Some(effect)
  }

  fn close(&mut self, store: &mut Store) {
    self.runtime.lock().unwrap().clear(store);
  }

  fn handle_message(&mut self, message: &ItemMessage) -> Option<ItemEffect> {
    let _plugin_scope = PluginScope::enter(&self.plugin_id);
    let options = self.take_options();
    let _options_scope = ScopedOptions::current(options.as_deref());
    let ctx = Context::new(host());
    let message = message_to_abi(message);
    let effect = self.inner.borrow_mut().handle_message(&ctx, &message);
    if effect == AbiEffect::None {
      return None;
    }
    Some(effect_from_abi(effect))
  }

  fn view_with_options<'a>(
    &self,
    config: &'a Config,
    store: &'a Store,
    id: IcedId,
    data: &'a dyn Any,
    options: Option<&ComponentOptions>,
  ) -> Element<'a, ItemMessage> {
    self.set_options(options);
    let options = self.take_options();

    let _options_scope = ScopedOptions::current(options.as_deref());

    self.view(config, store, id, data)
  }

  fn view<'a>(
    &self,
    config: &'a Config,
    store: &'a Store,
    id: IcedId,
    data: &'a dyn Any,
  ) -> Element<'a, ItemMessage> {
    let _plugin_scope = PluginScope::enter(&self.plugin_id);
    let _config_scope = ScopedConfig::current(config);
    let _notifications_scope = notifications_scope(store);
    let _store_scope = store_scope(store);

    crate::state::reset_canvas_pool();
    let ctx = Context::new(host());
    let node = self.inner.borrow().view(&ctx);
    let rendered = render_nodes(
      &node,
      RenderCtx {
        id: Some(id),
        widget_event: Some(self.event_name()),
      },
    );
    let content = iced::widget::container(rendered).padding(12.0);

    let settings = self.settings();
    if !settings.wrap_popup {
      return content.into();
    }

    let Some(popup) = data.downcast_ref::<PopupSettings>() else {
      return content.into();
    };

    let mut sized = SizedPopup::new(content)
      .with_backdrop(Backdrop::transparent().with_close_on_click(true))
      .with_position(popup.position.0.get(store), popup.position.1.get(store))
      .with_panel_edge(popup.panel_edge)
      .with_panel_insets(store, popup.monitor.as_deref())
      .with_on_close(ItemMessage::Effect(id, ItemEffect::Hide));

    sized = sized.with_width(if settings.width > 0.0 {
      settings.width
    } else {
      120.0
    });
    if settings.height > 0.0 {
      sized = sized.with_height(settings.height);
    }

    sized.into()
  }
}
