use std::{
  cell::RefCell,
  collections::{HashMap, HashSet},
};

use iced::{
  Color, ContentFit, Event, Length, keyboard, mouse,
  widget::{
    Space, container, image as image_widget, scrollable as scrollable_widget,
    scrollable::Direction as ScrollDirection,
  },
};
use slowshell_core::{
  listeners::ListenerAction,
  message::ItemMessage,
  types::{PayloadBox, Ustr},
};
use slowshell_plugin_abi::{
  Color as AbiColor, Image as AbiImage, Length as AbiLength, ROption, RString, RVec,
};

use crate::events::WidgetEvent;

use super::{RenderCtx, size, to_color};

pub(super) fn event_wrapper_element(
  id: &RString,
  ctx: &RenderCtx,
  child: iced::Element<'static, ItemMessage>,
) -> iced::Element<'static, ItemMessage> {
  let Some(widget_event) = ctx.widget_event.clone() else {
    return child;
  };

  let id = id.to_string();
  slowshell_widgets::EventWrapper::new(child, move |event, layout, cursor| {
    encode_wrapper_event(&widget_event, &id, event, layout.bounds(), cursor)
  })
  .into()
}

fn encode_wrapper_event(
  event_name: &Ustr,
  id: &str,
  event: &Event,
  bounds: iced::Rectangle,
  cursor: mouse::Cursor,
) -> Option<ItemMessage> {
  let value = match event {
    Event::Keyboard(keyboard::Event::KeyPressed {
      physical_key,
      text,
      modifiers,
      repeat,
      ..
    }) => {
      let code = physical_key_code(physical_key);
      let text = text.as_deref().unwrap_or("");
      let repeat = u32::from(*repeat);
      let mods = modifiers.bits();
      format!("keydown {code} {repeat} {mods} {text}")
    }
    Event::Keyboard(keyboard::Event::KeyReleased {
      physical_key,
      modifiers,
      ..
    }) => {
      let code = physical_key_code(physical_key);
      let mods = modifiers.bits();
      format!("keyup {code} {mods}")
    }
    Event::Mouse(mouse::Event::ButtonPressed(button)) if cursor.is_over(bounds) => {
      format!("mousedown {}", mouse_button_code(*button))
    }
    Event::Mouse(mouse::Event::ButtonReleased(button)) if cursor.is_over(bounds) => {
      format!("mouseup {}", mouse_button_code(*button))
    }
    Event::Mouse(mouse::Event::CursorMoved { position }) if cursor.is_over(bounds) => {
      format!("mousemove {} {}", position.x, position.y)
    }
    Event::Mouse(mouse::Event::WheelScrolled { delta }) if cursor.is_over(bounds) => match delta {
      mouse::ScrollDelta::Lines { x, y } => format!("wheel {x} {y} lines"),
      mouse::ScrollDelta::Pixels { x, y } => format!("wheel {x} {y} pixels"),
    },
    Event::Mouse(mouse::Event::CursorEntered) => "enter".to_owned(),
    Event::Mouse(mouse::Event::CursorLeft) => "exit".to_owned(),
    _ => return None,
  };

  Some(widget_event_message(
    event_name,
    WidgetEvent::custom(id.to_owned(), value),
  ))
}

fn physical_key_code(physical: &keyboard::key::Physical) -> u32 {
  match physical {
    keyboard::key::Physical::Code(code) => *code as u32,
    keyboard::key::Physical::Unidentified(native) => match native {
      keyboard::key::NativeCode::Android(code) | keyboard::key::NativeCode::Xkb(code) => *code,
      keyboard::key::NativeCode::MacOS(code) | keyboard::key::NativeCode::Windows(code) => {
        *code as u32
      }
      keyboard::key::NativeCode::Unidentified => u32::MAX,
    },
  }
}

fn mouse_button_code(button: mouse::Button) -> u32 {
  match button {
    mouse::Button::Left => 0,
    mouse::Button::Right => 1,
    mouse::Button::Middle => 2,
    mouse::Button::Back => 3,
    mouse::Button::Forward => 4,
    mouse::Button::Other(code) => 100 + code as u32,
  }
}

pub(super) fn scrollable_direction(width: AbiLength, height: AbiLength) -> ScrollDirection {
  let horizontal = width != AbiLength::Shrink;
  let vertical = height != AbiLength::Shrink;

  match (horizontal, vertical) {
    (true, true) => ScrollDirection::Both {
      vertical: scrollable_widget::Scrollbar::default(),
      horizontal: scrollable_widget::Scrollbar::default(),
    },
    (true, false) => ScrollDirection::Horizontal(scrollable_widget::Scrollbar::default()),
    _ => ScrollDirection::Vertical(scrollable_widget::Scrollbar::default()),
  }
}

pub(super) fn scroll_events(
  report_scroll: bool,
  ctx: &RenderCtx,
  scroll: scrollable_widget::Scrollable<'static, ItemMessage>,
) -> iced::Element<'static, ItemMessage> {
  if !report_scroll {
    return scroll.into();
  }

  let Some(widget_event) = ctx.widget_event.clone() else {
    return scroll.into();
  };

  let id = String::new();
  scroll
    .on_scroll(move |viewport| {
      let offset = viewport.absolute_offset();
      widget_event_message(
        &widget_event,
        WidgetEvent::scroll(id.clone(), [offset.x, offset.y]),
      )
    })
    .into()
}

pub(super) fn progress_element(
  value: f32,
  color: &ROption<AbiColor>,
  width: AbiLength,
  height: AbiLength,
) -> iced::Element<'static, ItemMessage> {
  let value = value.clamp(0.0, 1.0);
  let color = match color {
    ROption::RSome(color) => to_color(*color),
    ROption::RNone => Color::WHITE,
  };

  let h = match height {
    AbiLength::Fixed(h) => h,
    _ => 4.0,
  };

  let w = match width {
    AbiLength::Shrink => Length::Fixed(48.0),
    other => size(other),
  };

  let filled = (value * 1000.0).round().max(1.0) as u16;
  let empty = ((1.0 - value) * 1000.0).round().max(1.0) as u16;

  iced::widget::row![
    container(Space::new())
      .width(Length::FillPortion(filled))
      .height(Length::Fixed(h))
      .style(move |_theme| iced::widget::container::Style {
        background: Some(color.into()),
        border: iced::Border {
          radius: (h / 2.0).into(),
          ..Default::default()
        },
        ..Default::default()
      }),
    container(Space::new())
      .width(Length::FillPortion(empty))
      .height(Length::Fixed(h))
      .style(move |_theme| iced::widget::container::Style {
        background: Some(Color { a: 0.25, ..color }.into()),
        border: iced::Border {
          radius: (h / 2.0).into(),
          ..Default::default()
        },
        ..Default::default()
      }),
  ]
  .width(w)
  .into()
}

pub(super) fn slider_element(
  min: f32,
  max: f32,
  value: f32,
  step: f32,
  action: &ROption<RString>,
  width: AbiLength,
) -> iced::Element<'static, ItemMessage> {
  let action_name = action.as_ref().into_option().map(|a| a.to_string());
  let s = iced::widget::slider(min..=max, value, move |val| {
    if let Some(name) = &action_name {
      ItemMessage::Action(ListenerAction::Payload {
        name: format!("{name}:{val}").into(),
        payload: None,
      })
    } else {
      ItemMessage::Noop
    }
  })
  .step(if step > 0.0 { step } else { 1.0 })
  .width(size(width));
  s.into()
}

pub(super) fn canvas_element(
  cache_key: u64,
  pixel_width: u32,
  pixel_height: u32,
  width: AbiLength,
  height: AbiLength,
  pool_id: u64,
  pixels: &RVec<u8>,
) -> iced::Element<'static, ItemMessage> {
  if pixel_width == 0 || pixel_height == 0 {
    return iced::widget::space().into();
  }

  let Some(expected) = (pixel_width as usize)
    .checked_mul(pixel_height as usize)
    .and_then(|n| n.checked_mul(4))
  else {
    return iced::widget::space().into();
  };

  if cache_key != 0
    && let Some(handle) = image_cache_get(cache_key)
  {
    return image_widget(handle)
      .width(size(width))
      .height(size(height))
      .content_fit(ContentFit::Fill)
      .into();
  }

  let handle = if pool_id != 0 {
    crate::state::canvas_with(pool_id, |bytes| {
      (bytes.len() >= expected).then(|| {
        image_widget::Handle::from_rgba(pixel_width, pixel_height, bytes[..expected].to_vec())
      })
    })
    .flatten()
  } else {
    if pixels.len() < expected {
      eprintln!(
        "[plugin] canvas is {} bytes, expected {expected}",
        pixels.len()
      );
      return iced::widget::space().into();
    }
    Some(image_widget::Handle::from_rgba(
      pixel_width,
      pixel_height,
      pixels[..expected].to_vec(),
    ))
  };

  let Some(handle) = handle else {
    return iced::widget::space().into();
  };

  if cache_key != 0 {
    image_cache_put(cache_key, handle.clone());
  }

  image_widget(handle)
    .width(size(width))
    .height(size(height))
    .content_fit(ContentFit::Fill)
    .into()
}

fn build_image(
  handle: image_widget::Handle,
  width: AbiLength,
  height: AbiLength,
  border_radius: f32,
  rotation: f32,
) -> iced::Element<'static, ItemMessage> {
  let mut img = image_widget(handle).width(size(width)).height(size(height));

  if border_radius > 0.0 {
    img = img.border_radius(border_radius);
  }
  if rotation != 0.0 {
    img = img.rotation(iced::Rotation::Floating(iced::Radians(rotation)));
  }
  img.into()
}

pub(super) fn image_element(
  image: &AbiImage,
  width: AbiLength,
  height: AbiLength,
  border_radius: f32,
  rotation: f32,
) -> iced::Element<'static, ItemMessage> {
  let handle = match image {
    AbiImage::Rgba {
      cache_key,
      width: image_width,
      height: image_height,
      pixels,
    } => {
      if pixels.is_empty() || *image_width == 0 || *image_height == 0 {
        return iced::widget::space().into();
      }

      let Some(expected) = (*image_width as usize)
        .checked_mul(*image_height as usize)
        .and_then(|n| n.checked_mul(4))
      else {
        return iced::widget::space().into();
      };
      if pixels.len() < expected {
        eprintln!(
          "[plugin] raw RGBA image is {} bytes, expected {expected}",
          pixels.len()
        );
        return iced::widget::space().into();
      }

      if *cache_key != 0
        && let Some(handle) = image_cache_get(*cache_key)
      {
        return build_image(handle, width, height, border_radius, rotation);
      }

      let handle =
        image_widget::Handle::from_rgba(*image_width, *image_height, pixels[..expected].to_vec());
      if *cache_key != 0 {
        image_cache_put(*cache_key, handle.clone());
      }
      handle
    }

    AbiImage::Encoded { cache_key, bytes } => {
      if bytes.is_empty() {
        return iced::widget::space().into();
      }

      let key = if *cache_key == 0 {
        image_hash_key(bytes)
      } else {
        *cache_key
      };
      if let Some(handle) = image_cache_get(key) {
        return build_image(handle, width, height, border_radius, rotation);
      }

      match ::image::load_from_memory(bytes) {
        Ok(decoded) => {
          let rgba = decoded.to_rgba8();
          let (width, height) = rgba.dimensions();
          let handle = image_widget::Handle::from_rgba(width, height, rgba.into_raw());
          image_cache_put(key, handle.clone());
          handle
        }
        Err(err) => {
          eprintln!("[plugin] failed to decode image: {err}");
          return iced::widget::space().into();
        }
      }
    }

    AbiImage::Path(path) => image_widget::Handle::from_path(path.as_str()),
  };

  build_image(handle, width, height, border_radius, rotation)
}

#[derive(Default)]
struct ImageCache {
  scope: Option<Ustr>,
  entries: HashMap<(Option<Ustr>, u64), image_widget::Handle>,
  seen: HashSet<(Option<Ustr>, u64)>,
}

thread_local! {
  static IMAGE_CACHE: RefCell<ImageCache> = RefCell::new(ImageCache::default());
}

pub(super) fn image_cache_begin(scope: Option<Ustr>) {
  IMAGE_CACHE.with(|cache| {
    let mut cache = cache.borrow_mut();
    cache.scope = scope;
    cache.seen.clear();
  });
}

pub(super) fn image_cache_end() {
  IMAGE_CACHE.with(|cache| {
    let mut cache = cache.borrow_mut();
    let ImageCache {
      scope,
      entries,
      seen,
    } = &mut *cache;
    let scope = scope.clone();
    entries.retain(|key, _| key.0 != scope || seen.contains(key));
  });
}

fn image_cache_get(key: u64) -> Option<image_widget::Handle> {
  IMAGE_CACHE.with(|cache| {
    let mut cache = cache.borrow_mut();
    let id = (cache.scope.clone(), key);
    cache.seen.insert(id.clone());
    cache.entries.get(&id).cloned()
  })
}

fn image_cache_put(key: u64, handle: image_widget::Handle) {
  IMAGE_CACHE.with(|cache| {
    let mut cache = cache.borrow_mut();
    let id = (cache.scope.clone(), key);
    cache.seen.insert(id.clone());
    cache.entries.insert(id, handle);
  });
}

fn image_hash_key(bytes: &[u8]) -> u64 {
  let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
  for byte in bytes {
    hash ^= u64::from(*byte);
    hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
  }
  hash | (1u64 << 63)
}

pub(super) fn widget_event_message(event_name: &Ustr, event: WidgetEvent) -> ItemMessage {
  ItemMessage::Action(ListenerAction::Payload {
    name: event_name.clone(),
    payload: Some(PayloadBox::new(event)),
  })
}
