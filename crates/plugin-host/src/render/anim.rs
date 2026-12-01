use std::time::Duration;

use iced::{Color, Vector};
use iced_anim::{
  Motion,
  transition::{Curve, bezier::Bezier},
};
use slowshell_core::message::ItemMessage;
use slowshell_plugin_abi::{
  Animation, AnimationCurve, AnimationEdge, AnimationKind, AnimationMode, Color as AbiColor,
  CustomAnimation as AbiCustomAnimation, Node, ROption, RVec, SpringMotion,
};
use slowshell_widgets::{Animated, CustomAnimation, Easing, Mode, SlideIn};

use super::{RenderCtx, abi_color, render_plain, to_color};

pub(super) fn render_animated(
  child: &Node,
  animation: &Animation,
  ctx: &RenderCtx,
) -> iced::Element<'static, ItemMessage> {
  match animation.kind {
    AnimationKind::FadeIn => {
      return fade_element(child, animation, true, ctx);
    }
    AnimationKind::FadeOut => {
      return fade_element(child, animation, false, ctx);
    }
    _ => {}
  }

  let element = if animation.tween {
    let mode = animation_mode(animation);
    match child {
      Node::Progress { value, .. } => {
        let target = *value;
        let mut base = child.clone();
        inline_pooled_canvases(&mut base);
        let ctx = ctx.clone();
        Animated::new(target, move |value| {
          let mut local = base.clone();
          if let Node::Progress { value: target, .. } = &mut local {
            *target = *value;
          }
          render_plain(&local, &ctx)
        })
        .animation(mode)
        .animates_layout(true)
        .into()
      }

      Node::Text { color, .. } => {
        let target = match color {
          ROption::RSome(color) => to_color(*color),
          ROption::RNone => Color::WHITE,
        };
        let mut base = child.clone();
        inline_pooled_canvases(&mut base);
        let ctx = ctx.clone();
        Animated::new(target, move |color| {
          let mut local = base.clone();
          if let Node::Text { color: target, .. } = &mut local {
            *target = ROption::RSome(abi_color(*color));
          }
          render_plain(&local, &ctx)
        })
        .animation(mode)
        .into()
      }

      Node::Icon { color, .. } if matches!(color, ROption::RSome(_)) => {
        let target = match color {
          ROption::RSome(color) => to_color(*color),
          ROption::RNone => Color::WHITE,
        };
        let mut base = child.clone();
        inline_pooled_canvases(&mut base);
        let ctx = ctx.clone();
        Animated::new(target, move |color| {
          let mut local = base.clone();
          if let Node::Icon { color: target, .. } = &mut local {
            *target = ROption::RSome(abi_color(*color));
          }
          render_plain(&local, &ctx)
        })
        .animation(mode)
        .into()
      }

      _ => render_plain(child, ctx),
    }
  } else {
    render_plain(child, ctx)
  };

  match animation.kind {
    AnimationKind::Slide => slide_element(element, animation),
    AnimationKind::SlideIn(edge) => slide_edge_element(element, animation, edge, false),
    AnimationKind::SlideOut(edge) => slide_edge_element(element, animation, edge, true),
    AnimationKind::Custom(custom) => custom_element(element, animation, custom),
    _ => element,
  }
}

static CUSTOM_CURVE_SLOTS: std::sync::RwLock<Vec<extern "C" fn(f32) -> f32>> =
  std::sync::RwLock::new(Vec::new());

macro_rules! define_trampolines {
  ($($idx:tt => $name:ident),* $(,)?) => {
    $(
      fn $name(p: f32) -> f32 {
        call_slot($idx, p)
      }
    )*

    const TRAMPOLINES: [fn(f32) -> f32; 64] = [$($name),*];
  };
}

define_trampolines!(
  0 => trampoline_0, 1 => trampoline_1, 2 => trampoline_2, 3 => trampoline_3,
  4 => trampoline_4, 5 => trampoline_5, 6 => trampoline_6, 7 => trampoline_7,
  8 => trampoline_8, 9 => trampoline_9, 10 => trampoline_10, 11 => trampoline_11,
  12 => trampoline_12, 13 => trampoline_13, 14 => trampoline_14, 15 => trampoline_15,
  16 => trampoline_16, 17 => trampoline_17, 18 => trampoline_18, 19 => trampoline_19,
  20 => trampoline_20, 21 => trampoline_21, 22 => trampoline_22, 23 => trampoline_23,
  24 => trampoline_24, 25 => trampoline_25, 26 => trampoline_26, 27 => trampoline_27,
  28 => trampoline_28, 29 => trampoline_29, 30 => trampoline_30, 31 => trampoline_31,
  32 => trampoline_32, 33 => trampoline_33, 34 => trampoline_34, 35 => trampoline_35,
  36 => trampoline_36, 37 => trampoline_37, 38 => trampoline_38, 39 => trampoline_39,
  40 => trampoline_40, 41 => trampoline_41, 42 => trampoline_42, 43 => trampoline_43,
  44 => trampoline_44, 45 => trampoline_45, 46 => trampoline_46, 47 => trampoline_47,
  48 => trampoline_48, 49 => trampoline_49, 50 => trampoline_50, 51 => trampoline_51,
  52 => trampoline_52, 53 => trampoline_53, 54 => trampoline_54, 55 => trampoline_55,
  56 => trampoline_56, 57 => trampoline_57, 58 => trampoline_58, 59 => trampoline_59,
  60 => trampoline_60, 61 => trampoline_61, 62 => trampoline_62, 63 => trampoline_63,
);

fn call_slot(idx: usize, p: f32) -> f32 {
  if let Ok(slots) = CUSTOM_CURVE_SLOTS.read() {
    if let Some(&func) = slots.get(idx) {
      return func(p);
    }
  }
  p
}

fn get_custom_curve(f: extern "C" fn(f32) -> f32) -> Curve {
  if let Ok(mut slots) = CUSTOM_CURVE_SLOTS.write() {
    for (i, &existing) in slots.iter().enumerate() {
      if std::ptr::fn_addr_eq(existing, f) {
        return Curve::Custom(TRAMPOLINES[i]);
      }
    }
    let idx = slots.len();
    if idx >= TRAMPOLINES.len() {
      crate::state::plugin_log(format_args!(
        "[plugin] custom animation curve slot limit ({}) exceeded; falling back to linear",
        TRAMPOLINES.len()
      ));
      return Curve::Linear;
    }
    slots.push(f);
    Curve::Custom(TRAMPOLINES[idx])
  } else {
    Curve::Linear
  }
}

fn animation_mode(animation: &Animation) -> Mode {
  match &animation.mode {
    AnimationMode::Spring(motion) => {
      let mut m = match (motion.damping, motion.response_ms) {
        _ if (motion.damping - SpringMotion::SMOOTH.damping).abs() < 1e-4
          && motion.response_ms == SpringMotion::SMOOTH.response_ms =>
        {
          Motion::SMOOTH
        }
        _ if (motion.damping - SpringMotion::SNAPPY.damping).abs() < 1e-4
          && motion.response_ms == SpringMotion::SNAPPY.response_ms =>
        {
          Motion::SNAPPY
        }
        _ if (motion.damping - SpringMotion::BOUNCY.damping).abs() < 1e-4
          && motion.response_ms == SpringMotion::BOUNCY.response_ms =>
        {
          Motion::BOUNCY
        }
        _ if (motion.damping - SpringMotion::INSTANT.damping).abs() < 1e-4
          && motion.response_ms == SpringMotion::INSTANT.response_ms =>
        {
          Motion::INSTANT
        }
        _ => Motion {
          damping: motion.damping,
          response: Duration::from_millis(motion.response_ms as u64),
        },
      };
      if motion.response_ms != 500 && motion.response_ms > 0 {
        m = m.with_duration(Duration::from_millis(motion.response_ms as u64));
      }
      m.with_damping(motion.damping).into()
    }
    AnimationMode::Transition(transition) => {
      let curve = match transition.curve {
        AnimationCurve::Linear => Curve::Linear,
        AnimationCurve::Ease => Curve::Ease,
        AnimationCurve::EaseIn => Curve::EaseIn,
        AnimationCurve::EaseOut => Curve::EaseOut,
        AnimationCurve::EaseInOut => Curve::EaseInOut,
        AnimationCurve::Bezier(b) => Curve::Bezier(Bezier::new(b.x1, b.y1, b.x2, b.y2)),
        AnimationCurve::Custom(f) => get_custom_curve(f),
      };

      let duration = if transition.duration_ms > 0 {
        transition.duration_ms
      } else {
        animation.duration_ms.max(1)
      };

      Easing {
        curve,
        duration: Duration::from_millis(duration as u64),
        reversible: transition.reversible,
      }
      .into()
    }
  }
}

fn animation_generation(animation: &Animation) -> u64 {
  use std::hash::{Hash, Hasher};

  let mut hasher = std::collections::hash_map::DefaultHasher::new();
  format!("{animation:?}").hash(&mut hasher);
  hasher.finish()
}

fn slide_element(
  element: iced::Element<'static, ItemMessage>,
  animation: &Animation,
) -> iced::Element<'static, ItemMessage> {
  let offset = Vector::new(animation.offset_x, animation.offset_y);
  SlideIn::new(element, offset)
    .generation(animation_generation(animation))
    .animation(animation_mode(animation))
    .into()
}

fn slide_edge_element(
  element: iced::Element<'static, ItemMessage>,
  animation: &Animation,
  edge: AnimationEdge,
  closing: bool,
) -> iced::Element<'static, ItemMessage> {
  let distance_x = if animation.offset_x != 0.0 {
    animation.offset_x
  } else {
    100.0
  };
  let distance_y = if animation.offset_y != 0.0 {
    animation.offset_y
  } else {
    100.0
  };
  let offset = match edge {
    AnimationEdge::Top => Vector::new(0.0, -distance_y),
    AnimationEdge::Bottom => Vector::new(0.0, distance_y),
    AnimationEdge::Left => Vector::new(-distance_x, 0.0),
    AnimationEdge::Right => Vector::new(distance_x, 0.0),
  };
  SlideIn::new(element, offset)
    .closing(closing)
    .generation(animation_generation(animation))
    .animation(animation_mode(animation))
    .into()
}

fn custom_element(
  element: iced::Element<'static, ItemMessage>,
  animation: &Animation,
  custom: AbiCustomAnimation,
) -> iced::Element<'static, ItemMessage> {
  CustomAnimation::new(element, move |p| {
    let off = custom.offset(p);
    Vector::new(off.x, off.y)
  })
  .generation(animation_generation(animation))
  .animation(animation_mode(animation))
  .into()
}

fn fade_element(
  child: &Node,
  animation: &Animation,
  fade_in: bool,
  ctx: &RenderCtx,
) -> iced::Element<'static, ItemMessage> {
  let target = if fade_in { 1.0 } else { 0.0 };
  let initial = if fade_in { 0.0 } else { 1.0 };
  let mut base = child.clone();
  inline_pooled_canvases(&mut base);
  let ctx = ctx.clone();
  let mode = animation_mode(animation);

  Animated::new(target, move |alpha| {
    let mut local = base.clone();
    apply_alpha(&mut local, *alpha);
    render_plain(&local, &ctx)
  })
  .initial(initial)
  .generation(animation_generation(animation))
  .animation(mode)
  .into()
}

fn inline_pooled_canvases(node: &mut Node) {
  match node {
    Node::Canvas {
      pool_id, pixels, ..
    } => {
      if *pool_id != 0 {
        if let Some(copied) = crate::state::canvas_with(*pool_id, |slice| slice.to_vec()) {
          *pixels = RVec::from(copied);
        }
        *pool_id = 0;
      }
    }
    Node::Row { children, .. } | Node::Column { children, .. } | Node::Stack { children, .. } => {
      for child in children.iter_mut() {
        inline_pooled_canvases(child);
      }
    }
    Node::Container { child, .. }
    | Node::Clickable { child, .. }
    | Node::Scrollable { child, .. }
    | Node::EventWrapper { child, .. }
    | Node::Animated { child, .. } => inline_pooled_canvases(child),
    _ => {}
  }
}

fn apply_alpha(node: &mut Node, alpha: f32) {
  match node {
    Node::Text { color, .. } | Node::Icon { color, .. } | Node::Progress { color, .. } => {
      match color {
        ROption::RSome(c) => c.a *= alpha,
        ROption::RNone => {
          *color = ROption::RSome(AbiColor {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: alpha,
          })
        }
      }
    }
    Node::Container { child, style, .. } => {
      if let ROption::RSome(s) = style {
        if let ROption::RSome(bg) = &mut s.background {
          bg.a *= alpha;
        }
        if let ROption::RSome(tc) = &mut s.text_color {
          tc.a *= alpha;
        }
      }
      apply_alpha(child, alpha);
    }
    Node::Row { children, .. } | Node::Column { children, .. } | Node::Stack { children, .. } => {
      for c in children.iter_mut() {
        apply_alpha(c, alpha);
      }
    }
    Node::Clickable { child, .. }
    | Node::Scrollable { child, .. }
    | Node::EventWrapper { child, .. } => {
      apply_alpha(child, alpha);
    }
    _ => {}
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use slowshell_plugin_abi::Length as AbiLength;

  extern "C" fn test_curve(p: f32) -> f32 {
    p * p
  }

  #[test]
  fn inline_pooled_canvases_materializes_nested_pixels_before_pool_reset() {
    crate::state::reset_canvas_pool();
    let (ptr, len, pool_id) = crate::state::canvas_alloc(2, 1).unwrap();
    assert_eq!(len, 8);
    unsafe {
      std::slice::from_raw_parts_mut(ptr, len).copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
    }

    let mut node = Node::container(Node::Canvas {
      cache_key: 0,
      pixel_width: 2,
      pixel_height: 1,
      width: AbiLength::Fixed(2.0),
      height: AbiLength::Fixed(1.0),
      pixels: RVec::new(),
      pool_id,
      classes: RVec::new(),
    });

    inline_pooled_canvases(&mut node);
    crate::state::reset_canvas_pool();

    match &node {
      Node::Container { child, .. } => match &**child {
        Node::Canvas {
          pool_id, pixels, ..
        } => {
          assert_eq!(*pool_id, 0);
          assert_eq!(pixels.as_slice(), &[1, 2, 3, 4, 5, 6, 7, 8]);
        }
        _ => panic!("expected nested Canvas"),
      },
      _ => panic!("expected Container"),
    }
  }

  #[test]
  fn custom_curve_slots_deduplicate_without_wraparound() {
    assert_eq!(TRAMPOLINES.len(), 64);
    let Curve::Custom(first) = get_custom_curve(test_curve) else {
      panic!("expected Curve::Custom");
    };
    let Curve::Custom(second) = get_custom_curve(test_curve) else {
      panic!("expected Curve::Custom");
    };
    assert!(std::ptr::fn_addr_eq(first, second));
    assert_eq!(first(0.5), 0.25);
  }
}
