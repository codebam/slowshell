use std::collections::HashMap;

use slowshell_commons::panels::{PanelEdge, PanelPositions};
use slowshell_components::{Component, ComponentOptions};
use slowshell_config::Config;
use slowshell_core::{
  Store,
  listeners::ListenerAction,
  types::{OptionalPayloadBox, ToUstr, Ustr},
};
use slowshell_desktop::{DeployableDesktopItem, DesktopItem, EventFilter, MonitorScope};

use crate::{
  Panel, PanelConfig, PanelConfigs, PanelPayload, Position, build_panel_from_config, scope_monitors,
};

#[derive(Default)]
pub struct PanelDeloyer {
  last_configs: HashMap<String, PanelConfig>,
}

impl PanelDeloyer {
  pub fn new(config: &Config) -> Self {
    Self {
      last_configs: config.typed::<PanelConfigs>().cloned().unwrap_or_default(),
    }
  }
}

impl DeployableDesktopItem for PanelDeloyer {
  fn id(&self) -> &str {
    "panel-deployer"
  }

  fn deploys_on(&self) -> Vec<EventFilter> {
    vec![
      EventFilter::Payload("panel.create".into()),
      EventFilter::Named("config.reload".into()),
    ]
  }

  fn deploy(
    &mut self,
    config: &Config,
    store: &mut Store,
    action: &ListenerAction,
  ) -> miette::Result<Option<slowshell_desktop::DeployDesktopItemAction>> {
    match action {
      ListenerAction::Payload { name, payload } if &**name == "panel.create" => {
        let Some(payload) = payload.transform::<PanelPayload>() else {
          return Ok(None);
        };
        let Some(panel_name) = payload.name.clone() else {
          return Ok(None);
        };
        let position = payload.position;
        let height = payload.height;

        let scope = payload.monitor.clone().unwrap_or(MonitorScope::PerMonitor);
        let panel = Panel::new(&*panel_name, position)
          .with_height(height)
          .with_transparency(payload.enabled)
          .with_scope(scope.clone());

        if let Some(panels) = store.borrow_mut::<PanelPositions>() {
          panels.set(
            panel_name,
            match position {
              Position::Bottom => PanelEdge::Bottom { height },
              Position::Top => PanelEdge::Top { height },
              Position::Left => PanelEdge::Left { width: height },
              Position::Right => PanelEdge::Right { width: height },
            },
            scope_monitors(&scope),
          );
        }

        Ok(Some(slowshell_desktop::DeployDesktopItemAction::Deploy(
          Box::new(panel),
        )))
      }
      ListenerAction::Named(n)
      | ListenerAction::Signal { name: n, .. }
      | ListenerAction::Timer { name: n, .. }
        if n.as_ref() == "config.reload" =>
      {
        let Some(new_configs) = config.typed::<PanelConfigs>().cloned() else {
          return Ok(None);
        };

        if self.last_configs.is_empty() {
          self.last_configs = new_configs;
          return Ok(None);
        }

        let mut actions = Vec::new();

        for (name, _) in &self.last_configs {
          if !new_configs.contains_key(name) {
            let panel_id = format!("panel/{}", name.to_lowercase().replace(' ', "-")).to_ustr();
            if let Some(panels) = store.borrow_mut::<PanelPositions>() {
              panels.remove(name);
            }
            actions.push(slowshell_desktop::DeployDesktopItemAction::Destroy(
              panel_id,
            ));
          }
        }

        for (name, conf) in &new_configs {
          if !self.last_configs.contains_key(name) {
            let mut panel = build_panel_from_config(name, conf, store);
            let _ = panel.initialize(store);
            actions.push(slowshell_desktop::DeployDesktopItemAction::Deploy(
              Box::new(panel),
            ));
          }
        }

        self.last_configs = new_configs;

        if actions.is_empty() {
          Ok(None)
        } else {
          Ok(Some(slowshell_desktop::DeployDesktopItemAction::Many(
            actions,
          )))
        }
      }
      _ => Ok(None),
    }
  }
}

pub struct PanelItem {
  pub label: String,
  pub component: Option<Box<dyn Component>>,
  pub options: Option<ComponentOptions>,
  pub events: Option<Vec<EventFilter>>,
}

impl PanelItem {
  pub fn into_cell(self) -> PanelItemCell {
    PanelItemCell::Item(self)
  }
}

pub enum PanelItemCell {
  Group {
    label: String,
    items: Vec<PanelItem>,
    prefix: Option<PanelItem>,
    menu: Option<Ustr>,
  },
  Item(PanelItem),
}

impl PanelItemCell {
  pub fn into_all(self) -> Vec<PanelItem> {
    match self {
      PanelItemCell::Item(item) => vec![item],
      PanelItemCell::Group { items, prefix, .. } => {
        let mut res = items;
        if let Some(prefix) = prefix {
          res.push(prefix);
        }
        res
      }
    }
  }

  pub fn is_group(&self) -> bool {
    matches!(self, PanelItemCell::Group { .. })
  }

  pub fn as_item(&self) -> Option<&PanelItem> {
    match self {
      PanelItemCell::Item(item) => Some(item),
      _ => None,
    }
  }

  pub fn as_item_mut(&mut self) -> Option<&mut PanelItem> {
    match self {
      PanelItemCell::Item(item) => Some(item),
      _ => None,
    }
  }

  pub fn all(&self) -> impl Iterator<Item = &PanelItem> {
    match self {
      PanelItemCell::Item(item) => std::slice::from_ref(item).iter().chain(None),
      PanelItemCell::Group { items, prefix, .. } => items.iter().chain(prefix.as_ref()),
    }
  }

  pub fn all_mut(&mut self) -> impl Iterator<Item = &mut PanelItem> {
    match self {
      PanelItemCell::Item(item) => std::slice::from_mut(item).iter_mut().chain(None),
      PanelItemCell::Group { items, prefix, .. } => items.iter_mut().chain(prefix.as_mut()),
    }
  }

  pub fn label(&self) -> &str {
    match self {
      PanelItemCell::Item(item) => &item.label,
      PanelItemCell::Group { label, .. } => label,
    }
  }

  pub fn component(&self) -> Option<&Box<dyn Component>> {
    match self {
      PanelItemCell::Item(item) => item.component.as_ref(),
      PanelItemCell::Group { .. } => None,
    }
  }

  pub fn component_mut(&mut self) -> Option<&mut Box<dyn Component>> {
    match self {
      PanelItemCell::Item(item) => item.component.as_mut(),
      PanelItemCell::Group { .. } => None,
    }
  }

  pub fn group_items_mut(&mut self) -> Option<&mut Vec<PanelItem>> {
    match self {
      PanelItemCell::Item(_) => None,
      PanelItemCell::Group { items, .. } => Some(items),
    }
  }

  pub fn has_items(&self) -> bool {
    match self {
      PanelItemCell::Item(_) => false,
      PanelItemCell::Group { items, .. } => !items.is_empty(),
    }
  }

  pub fn options(&self) -> Option<&ComponentOptions> {
    match self {
      PanelItemCell::Item(item) => item.options.as_ref(),
      PanelItemCell::Group { .. } => None,
    }
  }

  pub fn should_hide_when_unhovered(&self) -> bool {
    match self {
      PanelItemCell::Item(item) => {
        item.options.as_ref().and_then(|o| o.str("render")) == Some("hover")
      }
      PanelItemCell::Group { items, prefix, .. } => {
        let prefix_hides = prefix.as_ref().map_or(true, |p| {
          p.options.as_ref().and_then(|o| o.str("render")) == Some("hover")
        });
        prefix_hides
          && items
            .iter()
            .all(|it| it.options.as_ref().and_then(|o| o.str("render")) == Some("hover"))
      }
    }
  }
}

#[derive(Default)]
pub struct PanelSections {
  pub left: Vec<PanelItemCell>,
  pub center: Vec<PanelItemCell>,
  pub right: Vec<PanelItemCell>,
}
