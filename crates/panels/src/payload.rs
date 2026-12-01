use std::collections::HashMap;

use slowshell_components::ComponentOptions;
use slowshell_config::{
  Value, child, find_node, node_children, node_name, prop_bool, prop_i64, prop_str, str_arg,
};
use slowshell_core::types::{PayloadBox, PayloadBuilderArgs, Ustr};
use slowshell_desktop::MonitorScope;

use crate::{
  PanelConfig, PanelConfigComponent, PanelConfigs, Position, config::parse_panel_component,
};

#[derive(Clone, Default)]
pub struct PanelPayload {
  pub(crate) height: u32,
  pub(crate) position: Position,
  pub(crate) monitor: Option<MonitorScope>,
  pub(crate) enabled: bool,
  pub(crate) transparent: bool,
  pub(crate) name: Option<Ustr>,
}

#[derive(Clone)]
pub struct PanelComponentPayload {
  pub(crate) section: Ustr,
  pub(crate) label: Ustr,
  pub(crate) component: Option<Ustr>,
  pub(crate) options: Option<ComponentOptions>,
}

impl Default for PanelComponentPayload {
  fn default() -> Self {
    Self {
      section: "center".into(),
      label: Default::default(),
      component: None,
      options: None,
    }
  }
}

pub(crate) fn build_panel_payload(command: &str, args: PayloadBuilderArgs) -> Option<PayloadBox> {
  if command == "panel.create" || command.ends_with(".configure") {
    let map = args.as_map();
    let name = if command == "panel.create" {
      Some(Ustr::from(*map.get("name")?))
    } else {
      None
    };

    return Some(PayloadBox::new(PanelPayload {
      height: map
        .get("height")
        .and_then(|x| x.parse::<u32>().ok())
        .unwrap_or(32)
        .max(1),
      enabled: map
        .get("enabled")
        .map(|x| *x != "false" && *x != "#false" && *x != "0")
        .unwrap_or(true),
      transparent: map
        .get("transparent")
        .map(|x| *x == "true" || *x == "#true" || *x == "1")
        .unwrap_or(false),
      monitor: map.get("monitor").map(|x| {
        if *x == "*" {
          MonitorScope::PerMonitor
        } else {
          MonitorScope::Single(Some(x.into()))
        }
      }),
      name,
      position: map
        .get("position")
        .and_then(|s| Position::from_str(&**s))
        .unwrap_or(Position::Top),
    }));
  }
  if command.ends_with(".add") || command.ends_with(".remove") {
    let map = args.as_map();
    let label = Ustr::from(*map.get("label")?);
    let section = Ustr::from(*map.get("section")?);

    return Some(PayloadBox::new(PanelComponentPayload {
      component: map.get("component").map(Ustr::from),
      label,
      options: map.get("options").map(|options_string| {
        let mut hashmap: HashMap<Ustr, Value> = HashMap::new();

        for group in options_string.split(',') {
          if let Some((k, v)) = group.split_once('=') {
            let k = k.trim();
            if !k.is_empty() {
              hashmap.insert(k.into(), v.trim().into());
            }
          }
        }

        ComponentOptions::from(hashmap)
      }),
      section,
    }));
  }
  None
}

pub(crate) fn parse_panel_configs(
  nodes: &[kdl::KdlNode],
) -> miette::Result<Option<Box<dyn std::any::Any + Send + Sync>>> {
  let Some(panels) = find_node(nodes, "panels") else {
    return Ok(None);
  };

  let mut configs: PanelConfigs = HashMap::new();
  for node in node_children(panels) {
    if node_name(node) != "panel" {
      continue;
    }
    let Some(name) = str_arg(node, 0) else {
      continue;
    };

    let mut conf = PanelConfig {
      position: prop_str(node, "position")
        .and_then(Position::from_str)
        .unwrap_or_default(),
      components: None,
      monitor: prop_str(node, "monitor").map(str::to_owned),
      height: prop_i64(node, "height").map(|height| height.max(1) as u32),
      transparent: prop_bool(node, "transparent").unwrap_or(false),
      overlay: prop_bool(node, "overlay").unwrap_or(false),
      autohide: prop_bool(node, "autohide").unwrap_or(false),
      autohide_trigger: prop_i64(node, "autohide-trigger").map(|trigger| trigger.max(0) as u32),
    };

    if let Some(components_node) = child(node, "components") {
      let mut components = HashMap::new();
      for section in ["left", "center", "right"] {
        if let Some(section_node) = child(components_node, section) {
          let items: Vec<PanelConfigComponent> = node_children(section_node)
            .iter()
            .filter_map(parse_panel_component)
            .collect();
          if !items.is_empty() {
            components.insert(section.to_string(), items);
          }
        }
      }
      conf.components = Some(components);
    }

    configs.insert(name.to_string(), conf);
  }

  Ok(Some(Box::new(configs)))
}
