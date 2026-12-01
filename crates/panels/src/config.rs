use std::collections::HashMap;

use iced_exwlshell::reexport::Anchor;
use slowshell_components::Components;
use slowshell_config::{
  Value, child_str_owned, node_children, node_name, node_options_map, str_arg,
};
use slowshell_core::{
  Store,
  types::{ToUstr, Ustr},
};
use slowshell_desktop::MonitorScope;

use crate::Panel;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Position {
  #[default]
  Top,
  Bottom,
  Left,
  Right,
}

impl Position {
  pub fn from_str(s: &str) -> Option<Self> {
    match s {
      "top" => Some(Position::Top),
      "bottom" => Some(Position::Bottom),
      "left" => Some(Position::Left),
      "right" => Some(Position::Right),
      _ => None,
    }
  }

  pub(crate) fn anchor(self) -> Anchor {
    match self {
      Position::Top => Anchor::Top | Anchor::Left | Anchor::Right,
      Position::Bottom => Anchor::Bottom | Anchor::Left | Anchor::Right,
      Position::Left => Anchor::Left | Anchor::Top | Anchor::Bottom,
      Position::Right => Anchor::Right | Anchor::Top | Anchor::Bottom,
    }
  }

  pub(crate) fn is_horizontal(self) -> bool {
    matches!(self, Position::Top | Position::Bottom)
  }
}

pub(crate) fn scope_monitors(scope: &MonitorScope) -> Option<Vec<Ustr>> {
  match scope {
    MonitorScope::PerMonitor => None,
    MonitorScope::Single(None) => None,
    MonitorScope::Single(Some(name)) => Some(vec![name.clone()]),
    MonitorScope::OnMonitors(names) => Some(names.clone()),
  }
}

#[derive(Clone, PartialEq, Debug)]
pub struct PanelConfigComponentItem {
  pub label: String,
  pub component: String,
  pub options: Option<HashMap<Ustr, Value>>,
}

#[derive(Clone, PartialEq, Debug)]
pub enum PanelConfigComponent {
  Named(String),
  Component(PanelConfigComponentItem),
  Group {
    label: String,
    items: Vec<PanelConfigComponent>,
    prefix: Option<PanelConfigComponentItem>,
    menu: Option<Ustr>,
  },
}

impl PanelConfigComponent {
  pub fn label(&self) -> String {
    match self {
      PanelConfigComponent::Named(s) => s.clone(),
      PanelConfigComponent::Component(PanelConfigComponentItem {
        label, component, ..
      }) => {
        if label.is_empty() {
          component.clone()
        } else {
          label.clone()
        }
      }
      PanelConfigComponent::Group { label, .. } => label.clone(),
    }
  }

  pub fn component(&self) -> Option<String> {
    match self {
      PanelConfigComponent::Named(name) => Some(name.clone()),
      PanelConfigComponent::Component(PanelConfigComponentItem { component, .. }) => {
        Some(component.clone())
      }
      _ => None,
    }
  }

  pub fn options(&self) -> Option<HashMap<Ustr, Value>> {
    match self {
      PanelConfigComponent::Named(_) => None,
      PanelConfigComponent::Component(PanelConfigComponentItem { options, .. }) => options.clone(),
      _ => None,
    }
  }

  pub fn foreground_services(&self) -> Vec<String> {
    let mut services = Vec::new();
    match self {
      PanelConfigComponent::Named(name) => {
        services.extend(
          slowshell_components::component_to_foreground_services(name)
            .into_iter()
            .map(str::to_string),
        );
      }
      PanelConfigComponent::Component(PanelConfigComponentItem { component, .. }) => {
        services.extend(
          slowshell_components::component_to_foreground_services(component)
            .into_iter()
            .map(str::to_string),
        );
      }
      PanelConfigComponent::Group { items, prefix, .. } => {
        if let Some(p) = prefix {
          services.extend(
            slowshell_components::component_to_foreground_services(&p.component)
              .into_iter()
              .map(str::to_string),
          );
        }
        for item in items {
          services.extend(item.foreground_services());
        }
      }
    }
    services
  }
}

#[derive(Clone, PartialEq, Debug)]
pub struct PanelConfig {
  pub position: Position,
  pub components: Option<HashMap<String, Vec<PanelConfigComponent>>>,
  pub monitor: Option<String>,
  pub height: Option<u32>,
  pub transparent: bool,
  pub overlay: bool,
  pub autohide: bool,
  pub autohide_trigger: Option<u32>,
}

pub type PanelConfigs = HashMap<String, PanelConfig>;

pub fn build_panel_from_config(name: &str, conf: &PanelConfig, store: &Store) -> Panel {
  let mut panel = Panel::new(name, conf.position)
    .with_transparency(conf.transparent)
    .with_overlay(conf.overlay)
    .with_autohide(conf.autohide);

  if let Some(height) = conf.height {
    panel = panel.with_height(height);
  }

  if let Some(trigger) = conf.autohide_trigger {
    panel = panel.with_trigger(trigger);
  }

  if let (Some(components), Some(registry)) = (&conf.components, store.borrow::<Components>()) {
    for section in ["left", "right", "center"] {
      if let Some(components) = components.get(section) {
        for component in components.iter() {
          if let PanelConfigComponent::Group {
            items,
            label,
            prefix,
            menu,
          } = component
          {
            panel = panel.with_group(
              section,
              label,
              menu.clone(),
              items
                .iter()
                .map(|component| {
                  (
                    component.label(),
                    component
                      .component()
                      .and_then(|name| registry.get(&Ustr::from(name)).map(|factory| factory())),
                    component.options().map(|x| x.into()),
                  )
                })
                .collect(),
              prefix.as_ref().map(|component| {
                (
                  if component.label.is_empty() {
                    component.component.clone()
                  } else {
                    component.label.clone()
                  },
                  registry
                    .get(&Ustr::from(&component.component))
                    .map(|factory| factory()),
                  component.options.clone().map(|x| x.into()),
                )
              }),
            );
          } else {
            panel = panel.with_item(
              section,
              component.label(),
              component
                .component()
                .and_then(|name| registry.get(&Ustr::from(name)).map(|factory| factory())),
              component.options().map(|x| x.into()),
            );
          }
        }
      }
    }
  }

  panel = panel.with_scope(match conf.monitor.as_deref() {
    Some("*") | None => MonitorScope::PerMonitor,
    Some(name) => MonitorScope::Single(Some(name.into())),
  });

  panel
}

pub(crate) fn parse_component_item(node: &kdl::KdlNode) -> Option<PanelConfigComponentItem> {
  let component = str_arg(node, 0)?.to_string();
  let label = child_str_owned(node, "label").unwrap_or_default();
  let mut options = node_options_map(node);
  options.remove(&"label".to_ustr());
  Some(PanelConfigComponentItem {
    label,
    component,
    options: if options.is_empty() {
      None
    } else {
      Some(options)
    },
  })
}

pub(crate) fn parse_panel_component(node: &kdl::KdlNode) -> Option<PanelConfigComponent> {
  match node_name(node) {
    "component" => {
      if node_children(node).is_empty() {
        Some(PanelConfigComponent::Named(str_arg(node, 0)?.to_string()))
      } else {
        Some(PanelConfigComponent::Component(parse_component_item(node)?))
      }
    }
    "group" => {
      let label = str_arg(node, 0)?.to_string();
      let mut items = Vec::new();
      let mut prefix = None;
      let mut menu = None::<Ustr>;
      for child in node_children(node) {
        match node_name(child) {
          "item" => {
            if let Some(item) = parse_component_item(child) {
              items.push(PanelConfigComponent::Component(item));
            }
          }
          "prefix" => prefix = parse_component_item(child),
          "menu" => menu = str_arg(child, 0).map(|s| s.into()),
          _ => {}
        }
      }
      Some(PanelConfigComponent::Group {
        label,
        items,
        prefix,
        menu,
      })
    }
    _ => None,
  }
}
