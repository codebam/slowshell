use iced::Element;
use slowshell_components::{Component, ComponentContext, ComponentOptions, spaced_component};
use slowshell_config::Config;
use slowshell_core::{
  Store,
  listeners::ListenerAction,
  message::{EventFilter, ItemEffect as CoreEffect, ItemMessage},
};
use slowshell_plugin_abi::{ComponentObjectBox, Context, ItemEffect as AbiEffect};

use crate::{
  events::{effect_from_abi, filters_to_core},
  host::host,
  render::{RenderCtx, render_nodes},
  state::{
    PluginScope, ScopedConfig, ScopedOptions, notifications_scope, store_scope_mut,
    with_plugin_calls,
  },
  surface::SurfaceRuntime,
};

pub(crate) struct PluginComponent {
  plugin_id: String,
  inner: ComponentObjectBox,
  runtime: SurfaceRuntime,
  hoverable: bool,
}

impl PluginComponent {
  pub(crate) fn new(plugin_id: String, inner: ComponentObjectBox, hoverable: bool) -> Self {
    Self {
      plugin_id,
      inner,
      runtime: SurfaceRuntime::new("component"),
      hoverable,
    }
  }
}

impl Component for PluginComponent {
  fn events(&self) -> Vec<EventFilter> {
    filters_to_core(&self.inner.events(), self.runtime.event_name())
  }

  fn foreground_services(&self) -> Vec<String> {
    let _plugin_scope = PluginScope::enter(&self.plugin_id);
    self
      .inner
      .foreground_services()
      .into_iter()
      .map(|s| s.into_string())
      .collect()
  }

  fn check_view(&self, store: &Store, options: Option<&ComponentOptions>) -> bool {
    let _plugin_scope = PluginScope::enter(&self.plugin_id);
    let _notifications_scope = notifications_scope(store);
    let _store_scope = crate::state::store_scope(store);
    let _options_scope = ScopedOptions::current(options);

    let ctx = Context::new(host());
    self.inner.check_view(&ctx)
  }

  fn watch(&mut self, store: &mut Store, options: Option<&ComponentOptions>) {
    self.runtime.clear(store);

    let calls = {
      let _plugin_scope = PluginScope::enter(&self.plugin_id);
      let _notifications_scope = notifications_scope(store);
      let _store_scope = store_scope_mut(store);
      let _options_scope = ScopedOptions::current(options);
      let ctx = Context::new(host());

      with_plugin_calls(|| {
        self.inner.watch(&ctx);
      })
      .1
    };
    self.runtime.apply_calls(store, calls);

    for svc in self.foreground_services() {
      slowshell_services::start_foreground(store, &svc);
    }
  }

  fn stop(&mut self, store: &Store, options: Option<&ComponentOptions>) {
    self.runtime.clear(store);

    let _plugin_scope = PluginScope::enter(&self.plugin_id);
    let _notifications_scope = notifications_scope(store);
    let _store_scope = crate::state::store_scope(store);
    let _options_scope = ScopedOptions::current(options);
    let ctx = Context::new(host());
    self.inner.stop(&ctx);
  }

  fn update(
    &mut self,
    config: &Config,
    store: &mut Store,
    event: &ListenerAction,
    options: Option<&ComponentOptions>,
  ) -> miette::Result<CoreEffect> {
    let (abi_event, targeted) = self.runtime.resolve_event(event);

    let (effect, calls) = {
      let _plugin_scope = PluginScope::enter(&self.plugin_id);
      let _config_scope = ScopedConfig::current(config);
      let _notifications_scope = notifications_scope(store);
      let _store_scope = store_scope_mut(store);
      let _options_scope = ScopedOptions::current(options);

      let ctx = Context::new(host());
      with_plugin_calls(|| self.inner.update(&ctx, &abi_event))
    };

    let redraw = self.runtime.apply_calls(store, calls);
    if effect == AbiEffect::Subscribe {
      return Ok(CoreEffect::Subscribe(self.events()));
    }
    let mut effect = effect_from_abi(effect);
    if effect == CoreEffect::None && (targeted || redraw) {
      effect = CoreEffect::Redraw;
    }
    Ok(effect)
  }

  fn view<'a>(
    &'a self,
    config: &'a Config,
    store: &'a Store,
    ctx: &ComponentContext,
    options: Option<&ComponentOptions>,
  ) -> Element<'a, ItemMessage> {
    let _plugin_scope = PluginScope::enter(&self.plugin_id);
    let _config_scope = ScopedConfig::current(config);
    let _notifications_scope = notifications_scope(store);
    let _store_scope = crate::state::store_scope(store);
    let _options_scope = ScopedOptions::current(options);

    crate::state::reset_canvas_pool();
    let host_ctx = Context::new(host());
    let node = self.inner.view(&host_ctx);

    let render_ctx = RenderCtx {
      id: None,
      widget_event: Some(self.runtime.event_name().clone()),
    };
    let rendered = render_nodes(&node, render_ctx);
    spaced_component(config, ctx, rendered, self.hoverable)
  }
}
