mod anim;
mod media;

use std::sync::Arc;

use iced::{
  Alignment, Background, Color, Length,
  widget::{column, container, row, scrollable as scrollable_widget, text, text_input},
};
use iced_exwlshell::reexport::IcedId;
use icss::theme::{css::ast::PseudoClass, resolve::computed::ComputedStyle};
use slowshell_config::style::container_style;
use slowshell_core::{
  listeners::ListenerAction,
  message::{ItemEffect, ItemMessage},
  types::{PayloadBuilderRegistry, Ustr, split_args},
};
use slowshell_plugin_abi::{
  Align as AbiAlign, Color as AbiColor, Length as AbiLength, Node, Padding as AbiPad, ROption,
  RString, RVec, Style as AbiStyle,
};
use slowshell_widgets::{HoverFlag, Icon, clickable};

use crate::state::current_config;

use self::{
  anim::render_animated,
  media::{
    canvas_element, event_wrapper_element, image_element, progress_element, scroll_events,
    scrollable_direction, slider_element, widget_event_message,
  },
};

#[derive(Clone)]
pub(crate) struct RenderCtx {
  pub id: Option<IcedId>,
  pub widget_event: Option<Ustr>,
}

pub(crate) fn render_nodes(node: &Node, ctx: RenderCtx) -> iced::Element<'static, ItemMessage> {
  media::image_cache_begin(ctx.widget_event.clone());
  let element = render_node(node, &ctx);
  media::image_cache_end();
  element
}

pub(super) fn render_node(node: &Node, ctx: &RenderCtx) -> iced::Element<'static, ItemMessage> {
  match node {
    Node::Animated { child, animation } => render_animated(child, animation, ctx),
    _ => render_plain(node, ctx),
  }
}

pub(super) fn render_plain(node: &Node, ctx: &RenderCtx) -> iced::Element<'static, ItemMessage> {
  match node {
    Node::Row {
      children,
      spacing,
      align,
      classes,
    } => {
      let body = row(render_children(children, ctx))
        .spacing(*spacing)
        .align_y(alignment(*align))
        .into();
      wrap_plain(body, classes)
    }

    Node::Column {
      children,
      spacing,
      align,
      classes,
    } => {
      let body = column(render_children(children, ctx))
        .spacing(*spacing)
        .align_x(alignment(*align))
        .into();
      wrap_plain(body, classes)
    }

    Node::Container {
      child,
      padding,
      align_x,
      align_y,
      style,
      width,
      height,
      classes,
    } => render_container(
      child, padding, *align_x, *align_y, style, *width, *height, classes, ctx,
    ),

    Node::Clickable {
      child,
      action,
      effect,
      classes,
    } => render_clickable(child, action, effect, classes, ctx),

    Node::Scrollable {
      child,
      width,
      height,
      report_scroll,
      classes,
    } => {
      let child = render_node(child, ctx);
      let scroll = scrollable_widget(child)
        .width(size(*width))
        .height(size(*height))
        .direction(scrollable_direction(*width, *height));
      let body = scroll_events(*report_scroll, ctx, scroll);
      wrap_plain(body, classes)
    }

    Node::Icon {
      name,
      size: icon_size,
      color,
      classes,
    } => {
      let style = node_style(classes);
      let mut icon = Icon::<ItemMessage>::new(name.to_string()).size((*icon_size).max(1.0) as u16);
      if let Some(color) = style.as_deref().and_then(text_color) {
        icon = icon.color(color);
      } else if let ROption::RSome(color) = color {
        icon = icon.color(to_color(*color));
      }
      wrap_plain(icon.into(), classes)
    }

    Node::Text {
      content,
      size: font_size,
      color,
      classes,
    } => {
      let style = node_style(classes);
      let color = style
        .as_deref()
        .and_then(text_color)
        .unwrap_or_else(|| match color {
          ROption::RSome(color) => to_color(*color),
          ROption::RNone => Color::WHITE,
        });
      let size = style
        .as_ref()
        .and_then(|style| style.length("font-size"))
        .unwrap_or(*font_size);
      let body = text(content.to_string()).size(size).color(color).into();
      wrap_plain(body, classes)
    }

    Node::Progress {
      value,
      color,
      width,
      height,
      classes,
    } => wrap_plain(progress_element(*value, color, *width, *height), classes),

    Node::Image {
      image,
      width,
      height,
      border_radius,
      rotation,
      classes,
    } => wrap_plain(
      image_element(image, *width, *height, *border_radius, *rotation),
      classes,
    ),

    Node::Slider {
      min,
      max,
      value,
      step,
      action,
      width,
      classes,
    } => wrap_plain(
      slider_element(*min, *max, *value, *step, action, *width),
      classes,
    ),

    Node::Stack {
      children,
      width,
      height,
      classes,
    } => {
      let elements: Vec<iced::Element<'static, ItemMessage>> =
        children.iter().map(|c| render_node(c, ctx)).collect();
      let stack = iced::widget::stack(elements)
        .width(size(*width))
        .height(size(*height));
      wrap_plain(stack.into(), classes)
    }

    Node::Canvas {
      cache_key,
      pixel_width,
      pixel_height,
      width,
      height,
      pixels,
      pool_id,
      classes,
    } => wrap_plain(
      canvas_element(
        *cache_key,
        *pixel_width,
        *pixel_height,
        *width,
        *height,
        *pool_id,
        pixels,
      ),
      classes,
    ),

    Node::TextInput {
      id,
      value,
      placeholder,
      secure,
      size: font_size,
      color,
      width,
      classes,
    } => {
      let body = text_input_element(
        id,
        value,
        placeholder,
        *secure,
        *font_size,
        color,
        *width,
        classes,
        ctx,
      );
      wrap_plain(body, classes)
    }

    Node::EventWrapper { child, id, classes } => {
      let child = render_node(child, ctx);
      let body = event_wrapper_element(id, ctx, child);
      wrap_plain(body, classes)
    }

    Node::UnstableElement(unstable) => {
      let body = unstable.build();
      if unstable.classes.is_empty() {
        body
      } else {
        wrap_plain(body, &unstable.classes)
      }
    }

    Node::Animated { child, animation } => render_animated(child, animation, ctx),
  }
}

fn render_children(
  children: &RVec<Node>,
  ctx: &RenderCtx,
) -> Vec<iced::Element<'static, ItemMessage>> {
  children
    .iter()
    .map(|child| render_node(child, ctx))
    .collect()
}

fn style_container_with_hover<'a>(
  mut wrapped: iced::widget::Container<'a, ItemMessage>,
  classes: &RVec<RString>,
  inline_style: Option<&AbiStyle>,
) -> (iced::widget::Container<'a, ItemMessage>, Option<HoverFlag>) {
  let class_list = node_classes(classes);
  let computed = class_list.as_deref().and_then(computed_style);
  let mut hover_flag = None;

  if let Some(computed) = computed.as_deref()
    && let Some(base) = container_style(computed)
  {
    match class_list
      .as_deref()
      .and_then(|classes| node_hover_style(classes, base))
    {
      Some(hover) => {
        let flag = HoverFlag::default();
        wrapped = wrapped.style(flag.style(base, hover));
        hover_flag = Some(flag);
      }
      None => wrapped = wrapped.style(move |_| base),
    }
  } else if let Some(&style) = inline_style {
    wrapped = wrapped.style(move |_theme| inline_container_style(style));
  }

  (wrapped, hover_flag)
}

fn wrap_with_hover<'a>(
  element: iced::Element<'a, ItemMessage>,
  hover_flag: Option<HoverFlag>,
) -> iced::Element<'a, ItemMessage> {
  match hover_flag {
    Some(flag) => flag.track(element),
    None => element,
  }
}

fn wrap_plain(
  body: iced::Element<'static, ItemMessage>,
  classes: &RVec<RString>,
) -> iced::Element<'static, ItemMessage> {
  let (wrapped, hover_flag) = style_container_with_hover(container(body), classes, None);
  wrap_with_hover(wrapped.into(), hover_flag)
}

#[allow(clippy::too_many_arguments)]
fn render_container(
  child: &Node,
  padding: &AbiPad,
  align_x: AbiAlign,
  align_y: AbiAlign,
  style: &ROption<AbiStyle>,
  width: AbiLength,
  height: AbiLength,
  classes: &RVec<RString>,
  ctx: &RenderCtx,
) -> iced::Element<'static, ItemMessage> {
  let body = render_node(child, ctx);
  let padding = iced::Padding {
    top: padding.top,
    right: padding.right,
    bottom: padding.bottom,
    left: padding.left,
  };

  let wrapped = container(body)
    .padding(padding)
    .align_x(alignment(align_x))
    .align_y(alignment(align_y))
    .width(size(width))
    .height(size(height));

  let inline_style = match style {
    ROption::RSome(style) => Some(style),
    ROption::RNone => None,
  };
  let (wrapped, hover_flag) = style_container_with_hover(wrapped, classes, inline_style);
  wrap_with_hover(wrapped.into(), hover_flag)
}

fn render_clickable(
  child: &Node,
  action: &ROption<RString>,
  effect: &ROption<[usize; 4]>,
  classes: &RVec<RString>,
  ctx: &RenderCtx,
) -> iced::Element<'static, ItemMessage> {
  let body = render_node(child, ctx);
  let (wrapped, hover_flag) = style_container_with_hover(container(body), classes, None);

  let command = match action {
    ROption::RSome(action) => action.to_string(),
    ROption::RNone => String::new(),
  };
  let effect = match effect {
    ROption::RSome(effect) => Some(*effect),
    ROption::RNone => None,
  };

  let effect_target = ctx.id;
  let effect = effect.filter(|_| effect_target.is_some());
  let builders = crate::state::current_store()
    .and_then(|store| store.borrow::<Arc<PayloadBuilderRegistry>>().cloned());

  let element: iced::Element<'static, ItemMessage> = if effect.is_none() && command.is_empty() {
    wrapped.into()
  } else {
    clickable(wrapped.into(), move |_, _, _| {
      let action = (!command.is_empty()).then(|| {
        if let Some(tokens) = split_args(&command)
          && let Some((name, args)) = tokens.split_first()
        {
          let payload = builders
            .as_deref()
            .and_then(|registry| registry.build(name, args));
          ListenerAction::Payload {
            name: name.clone(),
            payload,
          }
        } else {
          ListenerAction::Payload {
            name: Ustr::from(command.as_str()),
            payload: None,
          }
        }
      });

      if let (Some(effect), Some(target)) = (effect, effect_target) {
        return Some(match action {
          Some(action) => ItemMessage::EffectAction(target, ItemEffect::Custom(effect), action),
          None => ItemMessage::Effect(target, ItemEffect::Custom(effect)),
        });
      }

      action.map(ItemMessage::Action)
    })
  };

  wrap_with_hover(element, hover_flag)
}

#[allow(clippy::too_many_arguments)]
fn text_input_element(
  id: &RString,
  value: &RString,
  placeholder: &RString,
  secure: bool,
  font_size: f32,
  color: &ROption<AbiColor>,
  width: AbiLength,
  classes: &RVec<RString>,
  ctx: &RenderCtx,
) -> iced::Element<'static, ItemMessage> {
  let style = node_style(classes);
  let color = style
    .as_deref()
    .and_then(text_color)
    .or_else(|| match color {
      ROption::RSome(color) => Some(to_color(*color)),
      ROption::RNone => None,
    });
  let widget_event = ctx.widget_event.clone();

  let mut input = text_input(placeholder.as_str(), value.as_str())
    .width(size(width))
    .secure(secure);

  let font_size = style
    .as_ref()
    .and_then(|style| style.length("font-size"))
    .or_else(|| (font_size > 0.0).then_some(font_size));
  if let Some(font_size) = font_size {
    input = input.size(font_size);
  }

  if let Some(widget_event) = widget_event {
    let input_id = id.to_string();
    let input_event = widget_event.clone();
    input = input.on_input(move |value| {
      widget_event_message(
        &input_event,
        crate::events::WidgetEvent::input(input_id.clone(), value),
      )
    });

    let submit_id = id.to_string();
    input = input.on_submit(widget_event_message(
      &widget_event,
      crate::events::WidgetEvent::submit(submit_id, value.to_string()),
    ));
  }

  if let Some(color) = color {
    input = input.style(move |_theme, _status| text_input::Style {
      value: color,
      ..text_input::default(_theme, _status)
    });
  }

  input.into()
}

pub(super) fn to_color(color: AbiColor) -> Color {
  Color::from_rgba(color.r, color.g, color.b, color.a)
}

pub(super) fn abi_color(color: Color) -> AbiColor {
  AbiColor {
    r: color.r,
    g: color.g,
    b: color.b,
    a: color.a,
  }
}

fn alignment(align: AbiAlign) -> Alignment {
  match align {
    AbiAlign::Center => Alignment::Center,
    AbiAlign::End => Alignment::End,
    _ => Alignment::Start,
  }
}

pub(super) fn size(length: AbiLength) -> Length {
  match length {
    AbiLength::Fill => Length::Fill,
    AbiLength::Fixed(value) => Length::Fixed(value),
    AbiLength::Shrink => Length::Shrink,
  }
}

fn node_classes(classes: &RVec<RString>) -> Option<Vec<&str>> {
  let mut result = Vec::new();
  for class in classes.iter() {
    result.extend(class.split_whitespace());
  }
  (!result.is_empty()).then_some(result)
}

fn computed_style(classes: &[&str]) -> Option<Arc<ComputedStyle>> {
  let config = current_config()?;
  Some(config.computed(classes))
}

fn node_style(classes: &RVec<RString>) -> Option<Arc<ComputedStyle>> {
  let classes = node_classes(classes)?;
  computed_style(&classes)
}

fn node_hover_style(
  classes: &[&str],
  base: iced::widget::container::Style,
) -> Option<iced::widget::container::Style> {
  let config = current_config()?;
  let hover = config.container_style_with_pseudo(classes, Some(PseudoClass::Hover));
  (hover != base).then_some(hover)
}

fn text_color(style: &ComputedStyle) -> Option<Color> {
  style.color("color").map(|color| color.to_iced())
}

fn inline_container_style(style: AbiStyle) -> iced::widget::container::Style {
  let background = match style.background {
    ROption::RSome(color) => Some(Background::Color(to_color(color))),
    ROption::RNone => None,
  };
  let text_color = match style.text_color {
    ROption::RSome(color) => Some(to_color(color)),
    ROption::RNone => None,
  };
  let border = match style.border {
    ROption::RSome(border) => iced::Border {
      color: to_color(border.color),
      width: border.width,
      radius: border.radius.into(),
    },
    ROption::RNone => iced::Border::default(),
  };

  iced::widget::container::Style {
    background,
    border,
    text_color,
    ..Default::default()
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn test_render_unstable_element() {
    let elem: iced::Element<'static, ItemMessage> = iced::widget::text("hello world").into();
    let node = Node::unstable_element(elem);
    let ctx = RenderCtx {
      id: None,
      widget_event: None,
    };
    let _element = render_nodes(&node, ctx);
  }
}
