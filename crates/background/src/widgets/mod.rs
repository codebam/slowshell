mod builtins;

pub use builtins::{ClockWidget, DesktopIconWidget, NowplayingWidget, SysmonWidget};

use std::collections::HashMap;

use iced::{
  Alignment, Element, Length,
  widget::{container, text},
};
use iced_exwlshell::reexport::{
  Anchor, BlurOption, IcedId, KeyboardInteractivity, Layer, NewLayerShellSettings, OutputOption,
};
use slowshell_config::Config;
use slowshell_core::{
  Store,
  listeners::ListenerAction,
  message::layer_size,
  types::{ToUstr, Ustr},
};
use slowshell_desktop::{
  DeployDesktopItemAction, DeployableDesktopItem, DesktopItem, EventFilter, ItemEffect,
  ItemMessage, MonitorScope, UpdateWhen, Visibility,
};
use slowshell_widgets::{ComponentOptions, Renderables};

pub struct DesktopWidget {
  cached_id: Ustr,
  name: Ustr,
  inner: Option<Ustr>,
  inner_data: Option<Box<dyn std::any::Any + Send>>,
  options: Option<ComponentOptions>,
  width: u32,
  height: u32,
  margin_x: i32,
  margin_y: i32,
  root: bool,
  anchor: WidgetAnchor,
  layer: WidgetLayer,
  scope: MonitorScope,
  hidden: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WidgetAnchor {
  TopLeft,
  TopCenter,
  TopRight,
  CenterLeft,
  Center,
  CenterRight,
  BottomLeft,
  BottomCenter,
  BottomRight,
}

impl Default for WidgetAnchor {
  fn default() -> Self {
    WidgetAnchor::TopLeft
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WidgetLayer {
  Bottom,
  Top,
  Overlay,
}

impl Default for WidgetLayer {
  fn default() -> Self {
    WidgetLayer::Bottom
  }
}

impl WidgetLayer {
  pub fn from_str(s: &str) -> Option<Self> {
    match s {
      "bottom" => Some(WidgetLayer::Bottom),
      "top" => Some(WidgetLayer::Top),
      "overlay" => Some(WidgetLayer::Overlay),
      _ => None,
    }
  }

  fn to_layer(self) -> Layer {
    match self {
      WidgetLayer::Bottom => Layer::Bottom,
      WidgetLayer::Top => Layer::Top,
      WidgetLayer::Overlay => Layer::Overlay,
    }
  }
}

impl WidgetAnchor {
  pub fn from_str(s: &str) -> Option<Self> {
    match s {
      "top-left" => Some(WidgetAnchor::TopLeft),
      "top-center" | "top" => Some(WidgetAnchor::TopCenter),
      "top-right" => Some(WidgetAnchor::TopRight),
      "center-left" | "left" => Some(WidgetAnchor::CenterLeft),
      "center-center" | "center" => Some(WidgetAnchor::Center),
      "center-right" | "right" => Some(WidgetAnchor::CenterRight),
      "bottom-left" => Some(WidgetAnchor::BottomLeft),
      "bottom-center" | "bottom" => Some(WidgetAnchor::BottomCenter),
      "bottom-right" => Some(WidgetAnchor::BottomRight),
      _ => None,
    }
  }

  fn placement(
    self,
    monitor: Option<(u32, u32)>,
    width: u32,
    height: u32,
    x: i32,
    y: i32,
  ) -> (Anchor, (i32, i32, i32, i32)) {
    let clamp = |value: i32| value.max(0);
    let centered = |outer: u32, inner: u32, offset: i32| {
      let max = (outer as i32 - inner as i32).max(0);
      ((outer as i32 - inner as i32) / 2 + offset).clamp(0, max)
    };

    match self {
      WidgetAnchor::TopLeft => (Anchor::Top | Anchor::Left, (clamp(y), 0, 0, clamp(x))),
      WidgetAnchor::TopCenter => match monitor {
        Some((monitor_width, _)) => (
          Anchor::Top | Anchor::Left,
          (clamp(y), 0, 0, centered(monitor_width, width, x)),
        ),
        None => (Anchor::Top, (clamp(y), 0, 0, 0)),
      },
      WidgetAnchor::TopRight => (Anchor::Top | Anchor::Right, (clamp(y), clamp(x), 0, 0)),
      WidgetAnchor::CenterLeft => match monitor {
        Some((_, monitor_height)) => (
          Anchor::Top | Anchor::Left,
          (centered(monitor_height, height, y), 0, 0, clamp(x)),
        ),
        None => (Anchor::Left, (0, 0, 0, clamp(x))),
      },
      WidgetAnchor::Center => match monitor {
        Some((monitor_width, monitor_height)) => (
          Anchor::Top | Anchor::Left,
          (
            centered(monitor_height, height, y),
            0,
            0,
            centered(monitor_width, width, x),
          ),
        ),
        None => (Anchor::empty(), (0, 0, 0, 0)),
      },
      WidgetAnchor::CenterRight => match monitor {
        Some((_, monitor_height)) => (
          Anchor::Top | Anchor::Right,
          (centered(monitor_height, height, y), clamp(x), 0, 0),
        ),
        None => (Anchor::Right, (0, clamp(x), 0, 0)),
      },
      WidgetAnchor::BottomLeft => (Anchor::Bottom | Anchor::Left, (0, 0, clamp(y), clamp(x))),
      WidgetAnchor::BottomCenter => match monitor {
        Some((monitor_width, _)) => (
          Anchor::Bottom | Anchor::Left,
          (0, 0, clamp(y), centered(monitor_width, width, x)),
        ),
        None => (Anchor::Bottom, (0, 0, clamp(y), 0)),
      },
      WidgetAnchor::BottomRight => (Anchor::Bottom | Anchor::Right, (0, clamp(x), clamp(y), 0)),
    }
  }
}

impl DesktopWidget {
  pub fn new(name: impl Into<Ustr>) -> Self {
    let name = name.into();
    let cached_id = format!("widget/{}", name.to_lowercase().replace(' ', "-")).to_ustr();
    Self {
      cached_id,
      name,
      inner: None,
      inner_data: None,
      options: None,
      width: 200,
      height: 200,
      margin_x: 0,
      margin_y: 0,
      root: false,
      anchor: WidgetAnchor::default(),
      layer: WidgetLayer::default(),
      scope: MonitorScope::default(),
      hidden: false,
    }
  }

  pub fn with_size(mut self, width: u32, height: u32) -> Self {
    self.width = width;
    self.height = height;
    self
  }

  pub fn with_position(mut self, x: i32, y: i32) -> Self {
    self.margin_x = x;
    self.margin_y = y;
    self
  }

  pub fn with_anchor(mut self, anchor: WidgetAnchor) -> Self {
    self.anchor = anchor;
    self
  }

  pub fn with_layer(mut self, layer: WidgetLayer) -> Self {
    self.layer = layer;
    self
  }

  pub fn with_scope(mut self, scope: MonitorScope) -> Self {
    self.scope = scope;
    self
  }

  pub fn with_renderable(mut self, inner: impl Into<Ustr>) -> Self {
    self.inner = Some(inner.into());
    self
  }

  pub fn with_options(mut self, options: Option<ComponentOptions>) -> Self {
    self.options = options;
    self
  }

  pub fn with_root(mut self, root: bool) -> Self {
    self.root = root;
    self
  }

  fn all_events(&self, store: &Store) -> Vec<EventFilter> {
    let mut events = self.init_events();

    if let Some(inner) = &self.inner
      && let Some(renderable) = store
        .borrow::<Renderables>()
        .and_then(|renderables| renderables.get(inner))
    {
      events.extend(renderable.events(store));
    }

    events
  }

  fn initialize_inner(&mut self, config: &Config, store: &mut Store) {
    if self.inner_data.is_some() {
      return;
    }

    let Some(current) = self.inner.clone() else {
      return;
    };

    let renderable = store
      .borrow_mut::<Renderables>()
      .and_then(|renderables| renderables.remove(&current));

    let Some(renderable) = renderable else {
      return;
    };

    self.inner_data =
      Some(renderable.initialize_with_options(config, store, self.options.as_ref()));

    if let Some(renderables) = store.borrow_mut::<Renderables>() {
      renderables.insert(current, renderable);
    }
  }

  fn close_inner(&mut self, store: &mut Store) {
    let Some(current) = self.inner.clone() else {
      self.inner_data = None;
      return;
    };

    if let Some(mut renderable) = store
      .borrow_mut::<Renderables>()
      .and_then(|renderables| renderables.remove(&current))
    {
      renderable.close(store);
      if let Some(renderables) = store.borrow_mut::<Renderables>() {
        renderables.insert(current, renderable);
      }
    }

    self.inner_data = None;
  }

  fn event_prefix(&self) -> String {
    format!("widget.{}", self.name.to_lowercase().replace(' ', "-"))
  }
}

impl DesktopItem for DesktopWidget {
  fn id(&self) -> &str {
    &self.cached_id
  }

  fn layer(&self, _config: &Config, monitor: &str) -> NewLayerShellSettings {
    let (anchor, margins) = self.anchor.placement(
      slowshell_core::monitors::size(monitor),
      self.width,
      self.height,
      self.margin_x,
      self.margin_y,
    );

    NewLayerShellSettings {
      layer: self.layer.to_layer(),
      anchor,
      exclusive_zone: Some(-1),
      size: layer_size(self.width, self.height),
      margin: Some(margins),
      keyboard_interactivity: KeyboardInteractivity::None,
      events_transparent: false,
      namespace: Some(format!("slowshell-widget-{}", self.name.to_lowercase())),
      output_option: OutputOption::OutputName(monitor.to_string()),
      blur_option: BlurOption::None,
    }
  }

  fn visibility(&self) -> Visibility {
    Visibility::Visible
  }

  fn update_strategy(&self) -> UpdateWhen {
    UpdateWhen::OnDemand
  }

  fn monitor(&self, _config: &Config) -> MonitorScope {
    self.scope.clone()
  }

  fn init_events(&self) -> Vec<EventFilter> {
    let prefix = self.event_prefix();

    vec![
      EventFilter::Named(format!("{}.destroy", prefix).into()),
      EventFilter::Named(format!("{}.hide", prefix).into()),
      EventFilter::Named(format!("{}.show", prefix).into()),
      EventFilter::Named(format!("{}.toggle", prefix).into()),
      EventFilter::StartUp,
    ]
  }

  fn update(
    &mut self,
    config: &Config,
    store: &mut Store,
    event: &ListenerAction,
  ) -> miette::Result<ItemEffect> {
    let prefix = self.event_prefix();

    match event {
      ListenerAction::Named(name) if &**name == format!("{}.destroy", prefix) => {
        self.close_inner(store);
        Ok(ItemEffect::ReallyDestroy)
      }
      ListenerAction::Named(name) if &**name == format!("{}.hide", prefix) => {
        self.hidden = true;
        self.close_inner(store);
        Ok(ItemEffect::ReallyHide)
      }
      ListenerAction::Named(name) if &**name == format!("{}.show", prefix) => {
        self.hidden = false;
        self.initialize_inner(config, store);
        Ok(ItemEffect::ShowAndSubscribe(self.all_events(store)))
      }
      ListenerAction::Named(name) if &**name == format!("{}.toggle", prefix) => {
        if self.hidden {
          self.hidden = false;
          self.initialize_inner(config, store);
          Ok(ItemEffect::ShowAndSubscribe(self.all_events(store)))
        } else {
          self.hidden = true;
          self.close_inner(store);
          Ok(ItemEffect::ReallyHide)
        }
      }
      ListenerAction::StartUp => {
        self.initialize_inner(config, store);
        Ok(ItemEffect::Subscribe(self.all_events(store)))
      }
      _ => {
        self.initialize_inner(config, store);

        let Some(current) = self.inner.clone() else {
          return Ok(ItemEffect::None);
        };

        let renderable = store
          .borrow_mut::<Renderables>()
          .and_then(|x| x.remove(&current));

        let Some(mut renderable) = renderable else {
          return Ok(ItemEffect::None);
        };

        let data = self.inner_data.take();

        let effect = data.as_ref().and_then(|data| {
          renderable
            .on_event(config, store, event)
            .or_else(|| renderable.update(config, store, &**data))
        });

        self.inner_data = data;

        if let Some(renderables) = store.borrow_mut::<Renderables>() {
          renderables.insert(current, renderable);
        }

        Ok(effect.unwrap_or(ItemEffect::None))
      }
    }
  }

  fn view<'a>(
    &'a self,
    config: &'a Config,
    store: &'a Store,
    id: IcedId,
    _monitor: &str,
  ) -> Element<'a, ItemMessage> {
    let bg = config.palette().base;
    let text_color = config.palette().text;

    let mut content: Element<'_, ItemMessage> = text(&*self.name).size(14).color(text_color).into();

    if let Some(current) = &self.inner {
      if let Some(renderable) = store.borrow::<Renderables>().and_then(|x| x.get(current)) {
        let data: &dyn std::any::Any = match &self.inner_data {
          Some(data) => &**data,
          None => &(),
        };

        content = renderable
          .view_with_options(config, store, id, data, self.options.as_ref())
          .into();
      }
    };

    if self.root {
      content
    } else {
      container(content)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |_theme: &iced::Theme| container::Style {
          background: Some(iced::Background::Color(iced::Color { a: 0.6, ..bg })),
          border: iced::Border {
            radius: 12.0.into(),
            ..Default::default()
          },
          ..Default::default()
        })
        .into()
    }
  }
}

pub struct DesktopWidgetDeployer;

impl DeployableDesktopItem for DesktopWidgetDeployer {
  fn id(&self) -> &str {
    "widget-deployer"
  }

  fn deploys_on(&self) -> Vec<EventFilter> {
    vec![EventFilter::Payload("widget.create".into())]
  }

  fn deploy(
    &mut self,
    _config: &Config,
    _store: &mut Store,
    action: &ListenerAction,
  ) -> miette::Result<Option<DeployDesktopItemAction>> {
    let try_deploy = || {
      let (_name, _payload) = match action {
        ListenerAction::Payload { name, payload } if &**name == "widget.create" => {
          (name, payload.as_ref()?)
        }
        _ => return None,
      };
      None
    };

    Ok(try_deploy().map(|item| DeployDesktopItemAction::Deploy(item)))
  }
}

struct WidgetConfig {
  width: Option<u32>,
  height: Option<u32>,
  x: Option<i32>,
  y: Option<i32>,
  anchor: Option<WidgetAnchor>,
  layer: Option<WidgetLayer>,
  monitor: Option<String>,
  inner: Option<String>,
  options: Option<ComponentOptions>,
  root: bool,
}

type WidgetConfigs = HashMap<String, WidgetConfig>;

slowshell_registry::register_resources!(
  config: Unknown(Box::new(slowshell_config::ConfigParser {
    type_id: std::any::TypeId::of::<WidgetConfigs>(),
    de: |nodes| {
      let Some(widgets_node) = slowshell_config::find_node(nodes, "widgets") else {
        return Ok(None);
      };
      let mut widgets: WidgetConfigs = HashMap::new();
      for node in slowshell_config::node_children(widgets_node) {
        if slowshell_config::node_name(node) != "widget" {
          continue;
        }
        let Some(name) = slowshell_config::str_arg(node, 0) else {
          continue;
        };

        let mut options = slowshell_config::node_options_map(node);
        for key in [
          "width", "height", "x", "y", "anchor", "layer", "monitor", "inner",
        ] {
          options.remove(&key.to_ustr());
        }

        widgets.insert(
          name.to_string(),
          WidgetConfig {
            width: slowshell_config::child_i64(node, "width")
              .map(|v| v.clamp(1, i64::from(u32::MAX)) as u32),
            height: slowshell_config::child_i64(node, "height")
              .map(|v| v.clamp(1, i64::from(u32::MAX)) as u32),
            x: slowshell_config::child_i64(node, "x").map(|x| x as i32),
            y: slowshell_config::child_i64(node, "y").map(|y| y as i32),
            anchor: slowshell_config::child_str(node, "anchor").and_then(WidgetAnchor::from_str),
            layer: slowshell_config::child_str(node, "layer").and_then(WidgetLayer::from_str),
            monitor: slowshell_config::child_str_owned(node, "monitor"),
            inner: slowshell_config::child_str_owned(node, "inner"),
            options: (!options.is_empty()).then(|| ComponentOptions::from(options)),
            root: slowshell_config::child_bool(node, "root").unwrap_or_default(),
          },
        );
      }
      Ok(Some(Box::new(widgets)))
    },
  })),
  app: Item(|config, _| {
    let Some(widgets) = config.typed::<WidgetConfigs>() else {
      return Ok(vec![]);
    };

    Ok(
      widgets
        .iter()
        .map(|(name, conf)| {
          let mut widget = DesktopWidget::new(name.clone())
            .with_size(conf.width.unwrap_or(200), conf.height.unwrap_or(200))
            .with_position(conf.x.unwrap_or(0), conf.y.unwrap_or(0))
            .with_anchor(conf.anchor.unwrap_or_default())
            .with_layer(conf.layer.unwrap_or_default())
            .with_root(conf.root);

          if let Some(inner) = &conf.inner {
            widget = widget.with_renderable(inner);
          }

          widget = widget.with_options(conf.options.clone());

          widget = widget.with_scope(match conf.monitor.as_deref() {
            Some("*") => MonitorScope::PerMonitor,
            Some(name) => MonitorScope::Single(Some(name.into())),
            None => MonitorScope::default(),
          });

          Box::new(widget) as Box<dyn DesktopItem + Send>
        })
        .collect(),
    )
  }),
  app: Deployable(|_, _| {
    Ok(vec![
      Box::new(DesktopWidgetDeployer) as Box<dyn DeployableDesktopItem>,
    ])
  }),
);
