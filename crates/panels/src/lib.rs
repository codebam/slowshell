mod config;
mod payload;
mod sections;

pub use config::{
  PanelConfig, PanelConfigComponent, PanelConfigComponentItem, PanelConfigs, Position,
  build_panel_from_config,
};
pub use payload::{PanelComponentPayload, PanelPayload};
pub use sections::{PanelDeloyer, PanelItem, PanelItemCell, PanelSections};
pub use slowshell_commons::panels::{PanelEdge, PanelPositions};

use std::{
  any::TypeId,
  collections::{HashMap, VecDeque},
  time::{Duration, Instant},
};

use config::scope_monitors;
use iced_anim::{Animated as AnimatedValue, Easing};

use iced::{
  Alignment, Element, Length,
  widget::{Space, column, container, mouse_area, row},
};
use iced_exwlshell::reexport::{
  BlurOption, IcedId, KeyboardInteractivity, Layer, NewLayerShellSettings, OutputOption,
};
use slowshell_commons::panels::PanelOrientation;
use slowshell_components::{
  Component, ComponentContext, ComponentOptions, Components, MenuConfig, hover_background,
  menu_trigger, spaced_component,
};

use slowshell_config::{Config, ConfigParser};
use slowshell_core::{
  Store,
  commands::CommandEntry,
  listeners::ListenerAction,
  message::layer_size,
  types::{PayloadBuilder, ToUstr, Ustr, Void},
};
use slowshell_desktop::{
  DesktopItem, EventFilter, ItemEffect, ItemMessage, MonitorScope, UpdateWhen, Visibility,
  WindowSettings,
};

/// `panel.<name>.add`: `section` (left/center/right), `label`, `component`
/// `panel.<name>.remove`: `section`, `label`
/// `panel.<name>.configure`: `height`, `position`, `enabled`
/// `panel.<name>.destroy`
pub struct Panel {
  cached_id: Ustr,
  event_prefix: String,
  base_events: Vec<EventFilter>,
  name: Ustr,
  position: Position,
  height: u32,
  sections: PanelSections,
  scope: MonitorScope,
  enabled: bool,
  hidden: bool,
  transparent: bool,
  overlay: bool,
  pub(crate) hovered: bool,
  autohide: bool,
  trigger: i32,
  autohide_anim: Option<AnimatedValue<f32>>,
  autohide_current: f32,
  autohide_target: f32,
  autohide_settle: bool,
}

impl Panel {
  pub fn new(name: impl Into<Ustr>, position: Position) -> Self {
    let name = name.into();
    let cached_id = format!("panel/{}", name.to_lowercase().replace(' ', "-")).to_ustr();
    let event_prefix = format!("panel.{}", name.to_lowercase().replace(' ', "-"));
    let base_events = vec![
      EventFilter::Payload(format!("{event_prefix}.add").into()),
      EventFilter::Payload(format!("{event_prefix}.remove").into()),
      EventFilter::Payload(format!("{event_prefix}.configure").into()),
      EventFilter::Named(format!("{event_prefix}.destroy").into()),
      EventFilter::Named(format!("{event_prefix}.hide").into()),
      EventFilter::Named(format!("{event_prefix}.show").into()),
      EventFilter::Named(format!("{event_prefix}.toggle").into()),
      EventFilter::Named("config.reload".into()),
    ];
    Self {
      cached_id,
      event_prefix,
      base_events,
      name,
      position,
      height: 32,
      sections: PanelSections::default(),
      scope: MonitorScope::PerMonitor,
      enabled: true,
      hidden: false,
      transparent: false,
      overlay: false,
      hovered: false,
      autohide: false,
      trigger: 4,
      autohide_anim: None,
      autohide_current: 0.0,
      autohide_target: 0.0,
      autohide_settle: false,
    }
  }

  pub fn with_height(mut self, height: u32) -> Self {
    self.height = height;
    self
  }

  pub fn with_transparency(mut self, transparent: bool) -> Self {
    self.transparent = transparent;
    self
  }

  pub fn with_scope(mut self, scope: MonitorScope) -> Self {
    self.scope = scope;
    self
  }

  pub fn with_overlay(mut self, overlay: bool) -> Self {
    self.overlay = overlay;
    self
  }

  pub fn with_autohide(mut self, autohide: bool) -> Self {
    self.autohide = autohide;
    self.autohide_current = if autohide { 1.0 } else { 0.0 };
    self.autohide_target = self.autohide_current;
    self
  }

  pub fn with_trigger(mut self, trigger: u32) -> Self {
    self.trigger = trigger as i32;
    self
  }

  pub fn with_item(
    mut self,
    section: &str,
    label: impl Into<String>,
    component: Option<Box<dyn Component>>,
    options: Option<ComponentOptions>,
  ) -> Self {
    let item = PanelItem {
      label: label.into(),
      component,
      options,
      events: None,
    };
    match section {
      "left" => self.sections.left.push(item.into_cell()),
      "center" => self.sections.center.push(item.into_cell()),
      "right" => self.sections.right.push(item.into_cell()),
      _ => {}
    }
    self
  }

  pub fn with_group(
    mut self,
    section: &str,
    label: impl Into<String>,
    menu: Option<Ustr>,
    items: Vec<(
      impl Into<String>,
      Option<Box<dyn Component>>,
      Option<ComponentOptions>,
    )>,
    prefix: Option<(
      impl Into<String>,
      Option<Box<dyn Component>>,
      Option<ComponentOptions>,
    )>,
  ) -> Self {
    let item = PanelItemCell::Group {
      label: label.into(),
      items: items
        .into_iter()
        .map(|(label, component, options)| PanelItem {
          label: label.into(),
          component,
          options,
          events: None,
        })
        .collect(),
      prefix: prefix.map(|(label, component, options)| PanelItem {
        label: label.into(),
        component,
        options,
        events: None,
      }),
      menu,
    };

    match section {
      "left" => self.sections.left.push(item),
      "center" => self.sections.center.push(item),
      "right" => self.sections.right.push(item),
      _ => {}
    }
    self
  }

  fn event_prefix(&self) -> &str {
    &self.event_prefix
  }

  fn size(&self) -> (u32, u32) {
    if self.position.is_horizontal() {
      (0, self.height)
    } else {
      (self.height, 0)
    }
  }

  fn add_item_from_payload(&mut self, store: &mut Store, payload: &PanelComponentPayload) {
    let component = payload.component.as_ref().and_then(|name| {
      store
        .borrow::<Components>()
        .and_then(|registry| registry.get(name))
        .map(|factory| factory())
    });
    let options = payload.options.clone();

    let mut item = PanelItem {
      label: payload.label.to_string(),
      component,
      options: options,
      events: None,
    };

    if let Some(comp) = &mut item.component {
      comp.watch(store, item.options.as_ref());
    }

    match &*payload.section {
      "left" => self.sections.left.push(item.into_cell()),
      "right" => self.sections.right.push(item.into_cell()),
      _ => self.sections.center.push(item.into_cell()),
    }
  }

  fn remove_from_payload(&mut self, store: &mut Store, payload: &PanelComponentPayload) {
    let section = &payload.section;
    let label = payload.label.clone();

    let target = match &**section {
      "left" => &mut self.sections.left,
      "right" => &mut self.sections.right,
      _ => &mut self.sections.center,
    };

    target.retain_mut(|item| {
      if item.label() == &*label {
        for sub_item in item.all_mut() {
          if let Some(component) = &mut sub_item.component {
            component.stop(store, sub_item.options.as_ref());
          }
        }
        return false;
      }

      if let PanelItemCell::Group { items, prefix, .. } = item {
        items.retain_mut(|sub_item| {
          if sub_item.label == &*label {
            if let Some(component) = &mut sub_item.component {
              component.stop(store, sub_item.options.as_ref());
            }
            false
          } else {
            true
          }
        });
        return !items.is_empty() || prefix.is_some();
      }

      true
    });
  }

  fn diff_section(
    &mut self,
    section_name: &str,
    new_components: Option<&Vec<PanelConfigComponent>>,
    store: &mut Store,
  ) -> bool {
    let section_list = match section_name {
      "left" => &mut self.sections.left,
      "center" => &mut self.sections.center,
      "right" => &mut self.sections.right,
      _ => return false,
    };

    let Some(new_components) = new_components else {
      if section_list.is_empty() {
        return false;
      }
      for item_cell in section_list.drain(..) {
        for mut sub_item in item_cell.into_all() {
          if let Some(comp) = &mut sub_item.component {
            comp.stop(store, sub_item.options.as_ref());
          }
        }
      }
      return true;
    };

    let mut changed = false;
    let mut new_cells = Vec::new();
    let old_cells = std::mem::take(section_list);
    let mut old_map: HashMap<String, VecDeque<PanelItemCell>> = HashMap::new();
    for cell in old_cells {
      old_map
        .entry(cell.label().to_string())
        .or_default()
        .push_back(cell);
    }

    for conf_comp in new_components {
      let label = conf_comp.label();
      match conf_comp {
        PanelConfigComponent::Group {
          items: group_items,
          prefix: group_prefix,
          menu: group_menu,
          ..
        } => {
          let mut old_cell = pop_queued(&mut old_map, &label);
          let (existing_items, existing_prefix, existing_menu) = match old_cell.take() {
            Some(PanelItemCell::Group {
              items,
              prefix,
              menu,
              ..
            }) => (items, prefix, menu),
            Some(other) => {
              for mut item in other.into_all() {
                if let Some(comp) = &mut item.component {
                  comp.stop(store, item.options.as_ref());
                }
              }
              changed = true;
              (Vec::new(), None, None)
            }
            None => {
              changed = true;
              (Vec::new(), None, None)
            }
          };

          if existing_menu.as_ref() != group_menu.as_ref() {
            changed = true;
          }

          let mut old_item_map: HashMap<String, VecDeque<PanelItem>> = HashMap::new();
          for item in existing_items {
            old_item_map
              .entry(item.label.clone())
              .or_default()
              .push_back(item);
          }

          let mut new_group_items = Vec::new();
          for item_conf in group_items {
            let item_label = item_conf.label();
            let new_options: Option<ComponentOptions> = item_conf.options().map(|o| o.into());
            if let Some(mut existing) = pop_queued(&mut old_item_map, &item_label) {
              if existing.options != new_options {
                existing.options = new_options;
                if let Some(comp) = &mut existing.component {
                  comp.watch(store, existing.options.as_ref());
                }
                changed = true;
              }
              new_group_items.push(existing);
            } else {
              let comp = item_conf.component().and_then(|name| {
                store
                  .borrow::<Components>()
                  .and_then(|reg| reg.get(&Ustr::from(name)))
                  .map(|f| f())
              });
              let mut item = PanelItem {
                label: item_label,
                component: comp,
                options: new_options,
                events: None,
              };
              if let Some(comp) = &mut item.component {
                comp.watch(store, item.options.as_ref());
              }
              new_group_items.push(item);
              changed = true;
            }
          }

          for (_, queue) in old_item_map {
            for mut old_item in queue {
              if let Some(comp) = &mut old_item.component {
                comp.stop(store, old_item.options.as_ref());
              }
              changed = true;
            }
          }

          let new_prefix_item = if let Some(p_conf) = group_prefix {
            let p_label = if p_conf.label.is_empty() {
              p_conf.component.clone()
            } else {
              p_conf.label.clone()
            };
            let new_p_options: Option<ComponentOptions> = p_conf.options.clone().map(|o| o.into());
            if let Some(mut old_p) = existing_prefix {
              if old_p.options != new_p_options {
                old_p.options = new_p_options;
                if let Some(comp) = &mut old_p.component {
                  comp.watch(store, old_p.options.as_ref());
                }
                changed = true;
              }
              Some(old_p)
            } else {
              let comp = store
                .borrow::<Components>()
                .and_then(|reg| reg.get(&Ustr::from(&p_conf.component)))
                .map(|f| f());
              let mut item = PanelItem {
                label: p_label,
                component: comp,
                options: new_p_options,
                events: None,
              };
              if let Some(comp) = &mut item.component {
                comp.watch(store, item.options.as_ref());
              }
              changed = true;
              Some(item)
            }
          } else {
            if let Some(mut old_p) = existing_prefix {
              if let Some(comp) = &mut old_p.component {
                comp.stop(store, old_p.options.as_ref());
              }
              changed = true;
            }
            None
          };

          new_cells.push(PanelItemCell::Group {
            label,
            items: new_group_items,
            prefix: new_prefix_item,
            menu: group_menu.clone(),
          });
        }
        _ => {
          let new_options: Option<ComponentOptions> = conf_comp.options().map(|o| o.into());
          if let Some(old_cell) = pop_queued(&mut old_map, &label) {
            match old_cell {
              PanelItemCell::Item(mut item) => {
                if item.options != new_options {
                  item.options = new_options;
                  if let Some(comp) = &mut item.component {
                    comp.watch(store, item.options.as_ref());
                  }
                  changed = true;
                }
                new_cells.push(PanelItemCell::Item(item));
              }
              PanelItemCell::Group { items, prefix, .. } => {
                for mut item in items {
                  if let Some(comp) = &mut item.component {
                    comp.stop(store, item.options.as_ref());
                  }
                }
                if let Some(mut item) = prefix {
                  if let Some(comp) = &mut item.component {
                    comp.stop(store, item.options.as_ref());
                  }
                }
                let comp = conf_comp.component().and_then(|name| {
                  store
                    .borrow::<Components>()
                    .and_then(|reg| reg.get(&Ustr::from(name)))
                    .map(|f| f())
                });
                let mut item = PanelItem {
                  label,
                  component: comp,
                  options: new_options,
                  events: None,
                };
                if let Some(comp) = &mut item.component {
                  comp.watch(store, item.options.as_ref());
                }
                new_cells.push(PanelItemCell::Item(item));
                changed = true;
              }
            }
          } else {
            let comp = conf_comp.component().and_then(|name| {
              store
                .borrow::<Components>()
                .and_then(|reg| reg.get(&Ustr::from(name)))
                .map(|f| f())
            });
            let mut item = PanelItem {
              label,
              component: comp,
              options: new_options,
              events: None,
            };
            if let Some(comp) = &mut item.component {
              comp.watch(store, item.options.as_ref());
            }
            new_cells.push(PanelItemCell::Item(item));
            changed = true;
          }
        }
      }
    }

    for (_, queue) in old_map {
      for cell in queue {
        for mut item in cell.into_all() {
          if let Some(comp) = &mut item.component {
            comp.stop(store, item.options.as_ref());
          }
        }
      }
      changed = true;
    }

    *section_list = new_cells;
    changed
  }

  fn configure_from_payload(&mut self, payload: &PanelPayload) {
    self.height = payload.height;
    self.position = payload.position;
    self.enabled = payload.enabled;
    self.transparent = payload.transparent;
  }

  fn edge(&self) -> PanelEdge {
    match self.position {
      Position::Bottom => PanelEdge::Bottom {
        height: self.height,
      },
      Position::Top => PanelEdge::Top {
        height: self.height,
      },
      Position::Left => PanelEdge::Left { width: self.height },
      Position::Right => PanelEdge::Right { width: self.height },
    }
  }

  fn exclusive_zone(&self, collapsed: bool) -> i32 {
    if self.overlay {
      -1
    } else if collapsed {
      0
    } else {
      self.height as i32
    }
  }

  fn collapsed_margin(&self) -> (i32, i32, i32, i32) {
    let height = self.height as i32;
    let trigger = self.trigger.clamp(0, (height - 1).max(0));
    let offset = -(height - trigger);
    match self.position {
      Position::Top => (offset, 0, 0, 0),
      Position::Bottom => (0, 0, offset, 0),
      Position::Left => (0, 0, 0, offset),
      Position::Right => (0, offset, 0, 0),
    }
  }

  fn start_autohide(&mut self, target: f32) -> bool {
    if (target - self.autohide_target).abs() < f32::EPSILON && self.autohide_anim.is_some() {
      return false;
    }

    if (target - self.autohide_current).abs() < f32::EPSILON && self.autohide_anim.is_none() {
      return false;
    }

    self.autohide_target = target;

    let mode = Easing::EASE_OUT.with_duration(Duration::from_millis(130));
    let mut anim = AnimatedValue::new(self.autohide_current, mode);
    anim.set_target(target);
    self.autohide_anim = Some(anim);
    self.autohide_settle = false;

    true
  }

  fn autohide_margin(&self, factor: f32) -> (i32, i32, i32, i32) {
    let (top, right, bottom, left) = self.collapsed_margin();
    let lerp = |value: i32| (value as f32 * factor).round() as i32;
    (lerp(top), lerp(right), lerp(bottom), lerp(left))
  }

  fn autohide_tick(&mut self) -> ItemEffect {
    if self.autohide_settle {
      self.autohide_anim = None;
      self.autohide_settle = false;
      return ItemEffect::Subscribe(self.all_events());
    }

    let (top, right, bottom, left) = self.collapsed_margin();
    let exclusive = self.exclusive_zone(self.autohide_target > 0.5);

    let Some(anim) = self.autohide_anim.as_mut() else {
      return ItemEffect::None;
    };

    anim.tick(Instant::now());
    let factor = *anim.value();
    let animating = anim.is_animating();

    let lerp = |value: i32| (value as f32 * factor).round() as i32;
    let margin = (lerp(top), lerp(right), lerp(bottom), lerp(left));

    self.autohide_current = factor;

    if animating {
      ItemEffect::UpdateWindow(WindowSettings {
        margin: Some(margin),
        ..Default::default()
      })
    } else {
      self.autohide_settle = true;
      ItemEffect::UpdateWindow(WindowSettings {
        margin: Some(margin),
        exclusive_zone: Some(exclusive),
        ..Default::default()
      })
    }
  }

  fn items(&self) -> impl Iterator<Item = &PanelItemCell> {
    self
      .sections
      .left
      .iter()
      .chain(self.sections.center.iter())
      .chain(self.sections.right.iter())
  }

  fn items_mut(&mut self) -> impl Iterator<Item = &mut PanelItemCell> {
    self
      .sections
      .left
      .iter_mut()
      .chain(self.sections.center.iter_mut())
      .chain(self.sections.right.iter_mut())
  }

  pub(crate) fn create_item<'a>(
    config: &'a Config,
    store: &'a Store,
    ctx: &ComponentContext,
    item: &'a PanelItem,
  ) -> Element<'a, ItemMessage> {
    match &item.component {
      Some(comp) => container(comp.view(config, store, ctx, item.options.as_ref())).into(),
      None => spaced_component(
        config,
        ctx,
        config.text(item.label.as_str(), &["item"]).into(),
        false,
      ),
    }
  }

  pub(crate) fn render_item<'a>(
    config: &'a Config,
    store: &'a Store,
    ctx: &ComponentContext,
    item: &'a PanelItemCell,
    horizontal: bool,
    hovered: bool,
  ) -> Element<'a, ItemMessage> {
    let item_size = config.sizing(&["item"]);
    let margin = config.computed(&["item"]).length("margin").unwrap_or(4.0);

    let mut has_prefix: Option<Element<'a, ItemMessage>> = None;
    let mut has_menu = None;

    let is_bare = match item {
      PanelItemCell::Item(item) => item
        .options
        .as_ref()
        .and_then(|o| o.bool("bare"))
        .unwrap_or(false),
      _ => false,
    };

    let content: Element<'a, ItemMessage> = match item {
      PanelItemCell::Item(item) => {
        if !hovered && item.options.as_ref().and_then(|o| o.str("render")) == Some("hover") {
          return Space::new().into();
        }
        if let Some(comp) = &item.component {
          if !comp.check_view(store, item.options.as_ref()) {
            return Space::new().into();
          }
        }
        Self::create_item(config, store, ctx, item)
      }

      PanelItemCell::Group {
        items,
        prefix,
        menu,
        ..
      } if item.has_items() => {
        has_menu = menu.clone();

        let child_ctx = ComponentContext {
          panel_name: ctx.panel_name,
          position: ctx.position,
          orientation: ctx.orientation,
          monitor: ctx.monitor,
          menu_suppressed: has_menu.is_some(),
        };

        let visible_items: Vec<&PanelItem> = items
          .iter()
          .filter(|it| {
            hovered || it.options.as_ref().and_then(|o| o.str("render")) != Some("hover")
          })
          .collect();

        let prefix_visible = prefix.as_ref().is_some_and(|p| {
          hovered || p.options.as_ref().and_then(|o| o.str("render")) != Some("hover")
        });

        if visible_items.is_empty() && !prefix_visible {
          return Space::new().into();
        }

        let main = if horizontal {
          row(
            visible_items
              .iter()
              .map(|item| Self::create_item(config, store, &child_ctx, item)),
          )
          .align_y(Alignment::Center)
          .width(if horizontal {
            Length::Shrink
          } else {
            Length::Fill
          })
          .height(if horizontal {
            Length::Fill
          } else {
            Length::Shrink
          })
          // .spacing(spacing)
          .into()
        } else {
          column(
            visible_items
              .iter()
              .map(|item| Self::create_item(config, store, &child_ctx, item)),
          )
          .width(if horizontal {
            Length::Shrink
          } else {
            Length::Fill
          })
          .height(if horizontal {
            Length::Fill
          } else {
            Length::Shrink
          })
          .align_x(Alignment::Center)
          // .spacing(spacing)
          .into()
        };

        if prefix_visible && let Some(prefix) = prefix {
          let highlight = prefix
            .options
            .as_ref()
            .and_then(|x| x.str("highlight"))
            .and_then(|name| config.palette().color(name));

          let prefix_content: Element<'a, ItemMessage> =
            Self::create_item(config, store, &child_ctx, prefix);

          let prefix_container = container(prefix_content)
            .padding(if ctx.orientation == PanelOrientation::Vertical {
              [item_size.pad_v / 2., 0.0]
            } else {
              [0.0, item_size.pad_h / 2.]
            })
            .width(if horizontal {
              Length::Shrink
            } else {
              Length::Fill
            })
            .height(if horizontal {
              Length::Fill
            } else {
              Length::Shrink
            })
            .align_x(Alignment::Center)
            .align_y(Alignment::Center);

          has_prefix = Some(match highlight {
            Some(bg) => prefix_container
              .style(move |_t: &iced::Theme| container::Style {
                background: Some(bg.into()),
                border: iced::Border {
                  radius: 4.0.into(),
                  ..Default::default()
                },
                ..Default::default()
              })
              .into(),
            None => prefix_container
              .style(config.container_cached(&["item"]))
              .into(),
          });
        };

        main
      }

      _ => return Space::new().into(),
    };

    if is_bare {
      return if horizontal {
        container(content)
          .height(Length::Fill)
          .align_y(Alignment::Center)
          .into()
      } else {
        container(content)
          .width(Length::Fill)
          .align_x(Alignment::Center)
          .into()
      };
    }

    let inner: Element<'_, _> = if let Some(prefix) = has_prefix {
      if horizontal {
        row![prefix, content]
          .height(Length::Fill)
          .align_y(Alignment::Center)
          .padding(if ctx.orientation == PanelOrientation::Vertical {
            [item_size.pad_v / 2., 0.0]
          } else {
            [0.0, item_size.pad_h / 2.]
          })
          .into()
      } else {
        column![prefix, content]
          .width(Length::Fill)
          .align_x(Alignment::Center)
          .padding(if ctx.orientation == PanelOrientation::Vertical {
            [item_size.pad_v / 2., 0.0]
          } else {
            [0.0, item_size.pad_h / 2.]
          })
          .into()
      }
    } else {
      container(content)
        .padding(if ctx.orientation == PanelOrientation::Vertical {
          [item_size.pad_v / 2., 0.0]
        } else {
          [0.0, item_size.pad_h / 2.]
        })
        .into()
    };

    let mut content = container(if let Some(menu) = has_menu {
      hover_background(
        config,
        ctx,
        menu_trigger(
          inner,
          MenuConfig {
            content: menu,
            panel_name: Some(ctx.panel_name.into()),
            position: ctx.position,
          },
          config,
          ctx,
          false,
        ),
      )
    } else {
      inner
    })
    .style(config.container_cached(&["item"]));

    if horizontal {
      content = content.height(Length::Fill).align_y(Alignment::Center);
    } else {
      content = content.width(Length::Fill).align_x(Alignment::Center);
    }

    if margin > 0.0 {
      container(content).padding(margin).into()
    } else {
      content.into()
    }
  }

  pub(crate) fn render_section<'a>(
    config: &'a Config,
    store: &'a Store,
    ctx: &ComponentContext,
    items: &'a [PanelItemCell],
    horizontal: bool,
    hovered: bool,
  ) -> Element<'a, ItemMessage> {
    if items.is_empty() {
      return Space::new().into();
    }

    let item_spacing = config.sizing(&["panel", "items"]).gap;

    let children: Vec<Element<'a, ItemMessage>> = items
      .iter()
      .filter(|i| hovered || !i.should_hide_when_unhovered())
      .map(|i| Self::render_item(config, store, ctx, i, horizontal, hovered))
      .collect();

    if children.is_empty() {
      return Space::new().into();
    }

    if horizontal {
      row(children).spacing(item_spacing).into()
    } else {
      column(children).spacing(item_spacing).into()
    }
  }

  fn all_events(&self) -> Vec<EventFilter> {
    let mut events = self.base_events.clone();
    if self.autohide_anim.is_some() {
      events.push(EventFilter::Frame);
    }
    for item in self.items() {
      for item in item.all() {
        if let Some(comp) = &item.component {
          events.extend(comp.events());
        }
      }
    }
    events
  }

  fn hide(&mut self, store: &mut Store) -> ItemEffect {
    if let Some(panels) = store.borrow_mut::<PanelPositions>() {
      panels.remove(&self.name);
    }
    self.hidden = true;
    self.hovered = false;
    self.autohide_anim = None;
    self.autohide_settle = false;
    if self.autohide {
      self.autohide_current = 1.0;
      self.autohide_target = 1.0;
    }
    ItemEffect::ReallyHide
  }

  fn show(&mut self, store: &mut Store) -> ItemEffect {
    if let Some(panels) = store.borrow_mut::<PanelPositions>() {
      let height = self.height;
      panels.set(
        self.name.clone(),
        match self.position {
          Position::Bottom => PanelEdge::Bottom { height },
          Position::Top => PanelEdge::Top { height },
          Position::Left => PanelEdge::Left { width: height },
          Position::Right => PanelEdge::Right { width: height },
        },
        scope_monitors(&self.scope),
      );
    }
    self.hidden = false;
    if self.autohide {
      self.autohide_anim = None;
      self.autohide_settle = false;
      self.autohide_current = if self.hovered { 0.0 } else { 1.0 };
      self.autohide_target = self.autohide_current;
    }
    ItemEffect::Show
  }
}

fn pop_queued<T>(map: &mut HashMap<String, VecDeque<T>>, key: &str) -> Option<T> {
  let queue = map.get_mut(key)?;
  let item = queue.pop_front();
  if queue.is_empty() {
    map.remove(key);
  }
  item
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PanelEventKind {
  Add,
  Remove,
  Configure,
  Destroy,
  Hide,
  Show,
  Toggle,
  Reload,
  Other,
}

fn panel_event_suffix<'a>(prefix: &str, name: &'a str) -> Option<&'a str> {
  name.strip_prefix(prefix)?.strip_prefix('.')
}

fn classify_evnet(prefix: &str, event: &ListenerAction) -> PanelEventKind {
  match event {
    ListenerAction::Payload { name, .. } => match panel_event_suffix(prefix, name) {
      Some("add") => PanelEventKind::Add,
      Some("remove") => PanelEventKind::Remove,
      Some("configure") => PanelEventKind::Configure,
      _ => PanelEventKind::Other,
    },
    ListenerAction::Named(name) => match panel_event_suffix(prefix, name) {
      Some("destroy") => PanelEventKind::Destroy,
      Some("hide") => PanelEventKind::Hide,
      Some("show") => PanelEventKind::Show,
      Some("toggle") => PanelEventKind::Toggle,
      _ if name.as_ref() == "config.reload" => PanelEventKind::Reload,
      _ => PanelEventKind::Other,
    },
    ListenerAction::Signal { name, .. } | ListenerAction::Timer { name, .. }
      if name.as_ref() == "config.reload" =>
    {
      PanelEventKind::Reload
    }
    _ => PanelEventKind::Other,
  }
}

fn handle_panel_config_reload(panel: &mut Panel, config: &Config, store: &mut Store) -> ItemEffect {
  let mut need_resubscribe = false;
  let mut window_changed = false;

  if let Some(configs) = config.typed::<PanelConfigs>()
    && let Some(conf) = configs.get(&*panel.name)
  {
    let old_edge = panel.edge();
    let old_autohide = panel.autohide;
    let old_overlay = panel.overlay;
    let old_trigger = panel.trigger;

    panel.height = conf.height.unwrap_or(32);
    panel.position = conf.position;
    panel.transparent = conf.transparent;
    panel.overlay = conf.overlay;
    panel.autohide = conf.autohide;
    if let Some(trigger) = conf.autohide_trigger {
      panel.trigger = trigger as i32;
    }

    if old_autohide != panel.autohide {
      panel.autohide_anim = None;
      panel.autohide_settle = false;
      panel.autohide_current = if panel.autohide && !panel.hovered {
        1.0
      } else {
        0.0
      };
      panel.autohide_target = panel.autohide_current;
    }

    if !panel.hidden
      && old_edge != panel.edge()
      && let Some(panels) = store.borrow_mut::<PanelPositions>()
    {
      panels.set(
        panel.name.clone(),
        panel.edge(),
        scope_monitors(&panel.scope),
      );
    }

    window_changed = old_edge != panel.edge()
      || old_autohide != panel.autohide
      || old_overlay != panel.overlay
      || old_trigger != panel.trigger;

    let left_changed = panel.diff_section(
      "left",
      conf.components.as_ref().and_then(|c| c.get("left")),
      store,
    );

    let center_changed = panel.diff_section(
      "center",
      conf.components.as_ref().and_then(|c| c.get("center")),
      store,
    );

    let right_changed = panel.diff_section(
      "right",
      conf.components.as_ref().and_then(|c| c.get("right")),
      store,
    );

    if left_changed || center_changed || right_changed {
      need_resubscribe = true;
    }
  }

  if need_resubscribe {
    ItemEffect::Subscribe(panel.all_events())
  } else if window_changed {
    let collapsed = panel.autohide && !panel.hovered;
    ItemEffect::UpdateWindow(WindowSettings {
      margin: Some(if collapsed {
        panel.collapsed_margin()
      } else {
        (0, 0, 0, 0)
      }),
      exclusive_zone: Some(panel.exclusive_zone(collapsed)),
      size: Some(panel.size()),
      anchor: Some(panel.position.anchor()),
    })
  } else {
    ItemEffect::Redraw
  }
}

impl DesktopItem for Panel {
  fn id(&self) -> &str {
    &self.cached_id
  }

  fn layer(&self, _config: &Config, monitor: &str) -> NewLayerShellSettings {
    let (w, h) = self.size();
    NewLayerShellSettings {
      layer: if self.overlay {
        Layer::Overlay
      } else {
        Layer::Top
      },
      anchor: self.position.anchor(),
      exclusive_zone: Some(self.exclusive_zone(self.autohide)),
      size: layer_size(w, h),
      margin: Some(if self.autohide {
        self.collapsed_margin()
      } else {
        (0, 0, 0, 0)
      }),
      keyboard_interactivity: KeyboardInteractivity::None,
      events_transparent: false,
      namespace: Some(format!("slowshell-panel-{}", self.name.to_lowercase())),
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
    self.all_events()
  }

  fn initialize(&mut self, store: &mut Store) -> miette::Result<Void> {
    for item in self.items_mut() {
      for sub_item in item.all_mut() {
        if let Some(comp) = &mut sub_item.component {
          comp.watch(store, sub_item.options.as_ref());
        }
      }
    }

    if let Some(panels) = store.borrow_mut::<PanelPositions>() {
      let height = self.height;
      panels.set(
        self.name.clone(),
        match self.position {
          Position::Bottom => PanelEdge::Bottom { height },
          Position::Top => PanelEdge::Top { height },
          Position::Left => PanelEdge::Left { width: height },
          Position::Right => PanelEdge::Right { width: height },
        },
        scope_monitors(&self.scope),
      );
    }

    Ok(Void)
  }

  fn update(
    &mut self,
    config: &Config,
    store: &mut Store,
    event: &ListenerAction,
  ) -> miette::Result<ItemEffect> {
    if matches!(event, ListenerAction::Frame) && self.autohide_anim.is_some() {
      return Ok(self.autohide_tick());
    }

    let mut effect = match classify_evnet(self.event_prefix(), event) {
      PanelEventKind::Add => {
        if let ListenerAction::Payload { payload, .. } = event
          && let Some(p) = payload
        {
          if let Some(p) = p.as_this::<PanelComponentPayload>() {
            self.add_item_from_payload(store, p);
          } else {
            eprintln!("[panel] ignoring invalid payload for {}.add", self.event_prefix);
          }
        }
        ItemEffect::Subscribe(self.all_events())
      }
      PanelEventKind::Remove => {
        if let ListenerAction::Payload { payload, .. } = event
          && let Some(p) = payload
        {
          if let Some(p) = p.as_this::<PanelComponentPayload>() {
            self.remove_from_payload(store, p);
          } else {
            eprintln!("[panel] ignoring invalid payload for {}.remove", self.event_prefix);
          }
        }
        ItemEffect::Subscribe(self.all_events())
      }
      PanelEventKind::Configure => {
        if let ListenerAction::Payload { payload, .. } = event
          && let Some(p) = payload
        {
          if let Some(p) = p.as_this::<PanelPayload>() {
            self.configure_from_payload(p);
          } else {
            eprintln!(
              "[panel] ignoring invalid payload for {}.configure",
              self.event_prefix
            );
          }
        }
        if !self.enabled {
          self.hidden = true;
          if let Some(panels) = store.borrow_mut::<PanelPositions>() {
            panels.remove(&self.name);
          }
          ItemEffect::Hide
        } else {
          self.hidden = false;
          let edge = self.edge();
          if let Some(panels) = store.borrow_mut::<PanelPositions>() {
            panels.set(self.name.clone(), edge, scope_monitors(&self.scope));
          }
          ItemEffect::UpdateWindow(WindowSettings {
            margin: Some(if self.autohide && !self.hovered {
              self.collapsed_margin()
            } else {
              (0, 0, 0, 0)
            }),
            exclusive_zone: Some(self.exclusive_zone(self.autohide && !self.hovered)),
            size: Some(self.size()),
            anchor: Some(self.position.anchor()),
          })
        }
      }
      PanelEventKind::Destroy => {
        if let Some(panels) = store.borrow_mut::<PanelPositions>() {
          panels.remove(&self.name);
        }
        for item in self.items_mut() {
          for sub_item in item.all_mut() {
            if let Some(comp) = &mut sub_item.component {
              comp.stop(store, sub_item.options.as_ref());
            }
          }
        }
        ItemEffect::ReallyDestroy
      }
      PanelEventKind::Hide => self.hide(store),
      PanelEventKind::Show => self.show(store),
      PanelEventKind::Toggle => {
        if self.hidden {
          self.show(store)
        } else {
          self.hide(store)
        }
      }
      PanelEventKind::Reload => handle_panel_config_reload(self, config, store),
      PanelEventKind::Other => ItemEffect::None,
    };

    let mut resubscribe = false;

    for item in self.items_mut() {
      for sub_item in item.all_mut() {
        if sub_item.events.is_none() && sub_item.component.is_some() {
          sub_item.events = Some(sub_item.component.as_ref().unwrap().events());
        }

        let matches = sub_item
          .events
          .as_ref()
          .is_some_and(|events| events.iter().any(|filter| filter.matches(event)));

        if matches
          && let Some(comp) = &mut sub_item.component
          && let Ok(comp_effect) = comp.update(config, store, event, sub_item.options.as_ref())
          && comp_effect != ItemEffect::None
        {
          if matches!(comp_effect, ItemEffect::Subscribe(_)) {
            resubscribe = true;
          } else if matches!(effect, ItemEffect::None)
            || (matches!(effect, ItemEffect::Redraw) && !matches!(comp_effect, ItemEffect::Redraw))
          {
            effect = comp_effect;
          }
        }
      }
    }

    if resubscribe && matches!(effect, ItemEffect::None | ItemEffect::Redraw) {
      effect = ItemEffect::Subscribe(self.all_events());
    }

    Ok(effect)
  }

  fn view<'a>(
    &'a self,
    config: &'a Config,
    store: &'a Store,
    id: IcedId,
    monitor: &str,
  ) -> Element<'a, ItemMessage> {
    let ctx = ComponentContext {
      panel_name: &*self.name,
      position: self.edge(),
      orientation: if self.position.is_horizontal() {
        PanelOrientation::Horizontal
      } else {
        PanelOrientation::Vertical
      },
      monitor,
      menu_suppressed: false,
    };
    let left = Self::render_section(
      config,
      store,
      &ctx,
      &self.sections.left,
      self.position.is_horizontal(),
      self.hovered,
    );
    let center = Self::render_section(
      config,
      store,
      &ctx,
      &self.sections.center,
      self.position.is_horizontal(),
      self.hovered,
    );
    let right = Self::render_section(
      config,
      store,
      &ctx,
      &self.sections.right,
      self.position.is_horizontal(),
      self.hovered,
    );

    let bar_content: Element<'_, ItemMessage> = if self.position.is_horizontal() {
      row![
        container(left).width(Length::Fill).align_left(Length::Fill),
        container(center)
          .width(Length::Shrink)
          .center_x(Length::Shrink),
        container(right)
          .width(Length::Fill)
          .align_right(Length::Fill),
      ]
      .align_y(iced::Alignment::Center)
      .height(Length::Fill)
      .width(Length::Fill)
      .into()
    } else {
      column![
        container(left).align_top(Length::Shrink),
        Space::new().height(Length::Fill),
        container(center).center_y(Length::Shrink),
        Space::new().height(Length::Fill),
        container(right).align_bottom(Length::Shrink),
      ]
      .align_x(iced::Alignment::Center)
      .width(Length::Fill)
      .height(Length::Fill)
      .into()
    };

    let panel_size = config.sizing(&["panel"]);

    let mut bar_container = container(bar_content)
      .width(Length::Fill)
      .height(Length::Fill)
      .padding(if self.position.is_horizontal() {
        [0.0, panel_size.pad_h]
      } else {
        [panel_size.pad_v, 0.0]
      });

    if !self.transparent {
      bar_container = bar_container.style(config.container_cached(&["panel"]));
    }

    let bar = mouse_area(bar_container).interaction(iced::mouse::Interaction::None);

    let bar = if self.autohide {
      let expanded = WindowSettings {
        margin: Some((0, 0, 0, 0)),
        exclusive_zone: Some(self.exclusive_zone(false)),
        ..Default::default()
      };
      let collapsed = WindowSettings {
        margin: Some(self.collapsed_margin()),
        exclusive_zone: Some(self.exclusive_zone(true)),
        ..Default::default()
      };
      bar
        .on_enter(ItemMessage::Effect(id, ItemEffect::UpdateWindow(expanded)))
        .on_exit(ItemMessage::Effect(id, ItemEffect::UpdateWindow(collapsed)))
    } else {
      bar
        .on_enter(ItemMessage::Effect(id, ItemEffect::Custom([55, 1, 0, 0])))
        .on_exit(ItemMessage::Effect(id, ItemEffect::Custom([55, 0, 0, 0])))
    };

    bar.into()
  }

  fn handle_message(&mut self, _store: Option<&mut Store>, message: &ItemMessage) -> ItemEffect {
    match message {
      ItemMessage::Effect(_, ItemEffect::UpdateWindow(settings)) if self.autohide => {
        let collapsed = settings.margin != Some((0, 0, 0, 0));
        self.hovered = !collapsed;
        let target = if collapsed { 1.0 } else { 0.0 };

        if !slowshell_core::animations::enabled() {
          if self.autohide_anim.is_some() {
            return ItemEffect::None;
          }

          self.autohide_settle = false;
          self.autohide_current = target;
          self.autohide_target = target;

          return ItemEffect::UpdateWindow(WindowSettings {
            margin: Some(self.autohide_margin(target)),
            exclusive_zone: Some(self.exclusive_zone(collapsed)),
            ..Default::default()
          });
        }

        if self.start_autohide(target) {
          ItemEffect::Subscribe(self.all_events())
        } else {
          ItemEffect::None
        }
      }
      ItemMessage::Effect(_, ItemEffect::Custom([55, state, 0, 0])) => {
        let new_hover = *state == 1;
        if self.hovered != new_hover {
          self.hovered = new_hover;
          ItemEffect::Redraw
        } else {
          ItemEffect::None
        }
      }
      ItemMessage::Effect(_, effect @ ItemEffect::UpdateWindow(_)) => effect.clone(),
      _ => ItemEffect::None,
    }
  }
}

slowshell_registry::register_resources!(
  payload: Unknown(PayloadBuilder {
    commands: &["panel."],
    build: payload::build_panel_payload,
  }.into_boxed()),
  config: Unknown(Box::new(ConfigParser {
    type_id: TypeId::of::<PanelConfigs>(),
    de: payload::parse_panel_configs,
  })),
  app: Item(|config, store| {
    Ok(
      config
        .typed::<PanelConfigs>()
        .ok_or_else(|| miette::miette!("No panel config found"))?
        .iter()
        .map(|(name, conf)| {
          let panel = build_panel_from_config(name, conf, store);
          Box::new(panel) as Box<dyn DesktopItem + Send>
        })
        .collect(),
    )
  }),
  panel: Style(
    include_str!("./style.icss").into()
  ),
  command: Command(
    CommandEntry::payload("popup.close").title("Close Popup")
  ),
  command: Command(
    CommandEntry::payload("panel.create").title("Create Panel")
  ),
);

#[cfg(test)]
mod tests {
  use super::*;
  use iced_exwlshell::reexport::Layer;
  use slowshell_config::Value;
  use std::collections::HashMap;

  #[test]
  fn test_panel_overlay_layer() {
    let top_panel = Panel::new("top_bar", Position::Top).with_overlay(false);
    let top_config = Config::default();
    let top_settings = top_panel.layer(&top_config, "DP-1");
    assert_eq!(top_settings.layer, Layer::Top);

    let overlay_panel = Panel::new("overlay_bar", Position::Top).with_overlay(true);
    let overlay_settings = overlay_panel.layer(&top_config, "DP-1");
    assert_eq!(overlay_settings.layer, Layer::Overlay);
  }

  #[test]
  fn test_panel_item_should_hide_when_unhovered() {
    let mut map = HashMap::new();
    map.insert("render".into(), Value::Str("hover".into()));
    let hover_item = PanelItem {
      label: "hover_comp".into(),
      component: None,
      options: Some(ComponentOptions::from(map)),
      events: None,
    };
    let cell = PanelItemCell::Item(hover_item);
    assert!(cell.should_hide_when_unhovered());

    let normal_item = PanelItem {
      label: "normal_comp".into(),
      component: None,
      options: None,
      events: None,
    };
    let normal_cell = PanelItemCell::Item(normal_item);
    assert!(!normal_cell.should_hide_when_unhovered());
  }

  #[test]
  fn test_bare_option_parsing() {
    let mut map = HashMap::new();
    map.insert("bare".into(), Value::Bool(true));
    let opts = ComponentOptions::from(map);
    assert_eq!(opts.bool("bare"), Some(true));
  }

  #[test]
  fn build_panel_payload_defaults_enabled_and_parses_options() {
    let create_args = [Ustr::from("name=top")];
    let create = payload::build_panel_payload(
      "panel.create",
      slowshell_core::types::PayloadBuilderArgs(&create_args),
    )
    .expect("create payload");
    let parsed = create.as_this::<PanelPayload>().unwrap();
    assert!(parsed.enabled);
    assert!(!parsed.transparent);

    let add_args = [
      Ustr::from("section=right"),
      Ustr::from("label=clock"),
      Ustr::from("options=format=%H:%M, interval=5"),
    ];
    let add = payload::build_panel_payload(
      "panel.top.add",
      slowshell_core::types::PayloadBuilderArgs(&add_args),
    )
    .expect("add payload");
    let comp = add.as_this::<PanelComponentPayload>().unwrap();
    let opts = comp.options.as_ref().unwrap();
    assert_eq!(opts.str("format"), Some("%H:%M"));
    assert_eq!(opts.str("interval"), Some("5"));
  }

  #[test]
  fn diff_section_reuses_duplicate_labels_and_remove_handles_groups() {
    let mut store = Store::new();
    let mut panel = Panel::new("top", Position::Top)
      .with_item("left", "separator", None, None)
      .with_item("left", "separator", None, None)
      .with_group(
        "right",
        "status",
        None,
        vec![("clock", None, None), ("audio", None, None)],
        None::<(&str, Option<Box<dyn Component>>, Option<ComponentOptions>)>,
      );

    let unchanged = panel.diff_section(
      "left",
      Some(&vec![
        PanelConfigComponent::Named("separator".into()),
        PanelConfigComponent::Named("separator".into()),
      ]),
      &mut store,
    );
    assert!(!unchanged);
    assert_eq!(panel.sections.left.len(), 2);

    panel.remove_from_payload(
      &mut store,
      &PanelComponentPayload {
        section: "right".into(),
        label: "clock".into(),
        component: None,
        options: None,
      },
    );
    assert_eq!(panel.sections.right.len(), 1);
    assert_eq!(panel.sections.right[0].all().count(), 1);

    panel.remove_from_payload(
      &mut store,
      &PanelComponentPayload {
        section: "right".into(),
        label: "audio".into(),
        component: None,
        options: None,
      },
    );
    assert!(panel.sections.right.is_empty());
  }

  #[test]
  fn configure_and_destroy_key_panel_positions_by_panel_name() {
    let config = Config::default();
    let mut store = Store::new();
    store.insert(PanelPositions::new());

    let mut panel = Panel::new("top", Position::Top);
    let _ = panel.initialize(&mut store);
    assert!(store.borrow::<PanelPositions>().unwrap().get("top").is_some());

    let _ = panel
      .update(
        &config,
        &mut store,
        &ListenerAction::Payload {
          name: "panel.top.configure".into(),
          payload: Some(slowshell_core::types::PayloadBox::new(PanelPayload {
            height: 44,
            position: Position::Bottom,
            monitor: None,
            enabled: true,
            transparent: false,
            name: None,
          })),
        },
      )
      .unwrap();

    let positions = store.borrow::<PanelPositions>().unwrap();
    assert_eq!(
      positions.get("top"),
      Some(&PanelEdge::Bottom { height: 44 })
    );
    assert!(positions.get("panel.top.configure").is_none());

    let effect = panel
      .update(
        &config,
        &mut store,
        &ListenerAction::Named("panel.top.destroy".into()),
      )
      .unwrap();
    assert_eq!(effect, ItemEffect::ReallyDestroy);
    assert!(store.borrow::<PanelPositions>().unwrap().get("top").is_none());
  }
}
