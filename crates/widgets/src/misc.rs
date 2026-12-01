use iced::{
  Alignment, Color, Element, Length,
  widget::{Space, container},
};

#[derive(Default)]
pub struct Separator {
  vertical: bool,
  circle: bool,
  size: Option<f32>,
  opacity: Option<f32>,
  padding: Option<[u16; 2]>,
  color: Option<Color>,
}

impl Separator {
  pub fn vertical(mut self, vertical: bool) -> Self {
    self.vertical = vertical;
    self
  }

  pub fn circle(mut self, circle: bool) -> Self {
    self.circle = circle;
    self
  }

  pub fn size(mut self, size: f32) -> Self {
    self.size = Some(size);
    self
  }

  pub fn opacity(mut self, opacity: f32) -> Self {
    self.opacity = Some(opacity);
    self
  }

  pub fn padding(mut self, padding: [u16; 2]) -> Self {
    self.padding = Some(padding);
    self
  }

  pub fn color(mut self, color: Color) -> Self {
    self.color = Some(color);
    self
  }

  fn resolved_color(&self) -> Color {
    let base = self.color.unwrap_or(Color::from_rgba(1.0, 1.0, 1.0, 0.08));
    Color {
      a: self.opacity.unwrap_or(base.a),
      ..base
    }
  }

  fn resolved_padding(&self) -> [u16; 2] {
    if self.circle {
      self.padding.unwrap_or([0, 0])
    } else if self.vertical {
      self.padding.unwrap_or([12, 0])
    } else {
      self.padding.unwrap_or([0, 12])
    }
  }
}

impl<Message> From<Separator> for Element<'static, Message>
where
  Message: 'static,
{
  fn from(separator: Separator) -> Self {
    let size = separator.size.unwrap_or(1.5);
    let color = separator.resolved_color();
    let padding = separator.resolved_padding();

    let content = if separator.circle {
      Space::new().width(size).height(size)
    } else if separator.vertical {
      Space::new().height(Length::Fill).width(size)
    } else {
      Space::new().width(Length::Fill).height(size)
    };

    let radius = if separator.circle { size / 2.0 } else { 6.0 };

    let mut cont = container(content).style(move |_t: &iced::Theme| container::Style {
      background: Some(color.into()),
      border: iced::Border {
        radius: radius.into(),
        ..Default::default()
      },
      ..container::Style::default()
    });

    if separator.circle {
      cont = cont.width(size).height(size);

      container(cont)
        .padding(padding)
        .width(if separator.vertical {
          Length::Shrink
        } else {
          Length::Fill
        })
        .height(if separator.vertical {
          Length::Fill
        } else {
          Length::Shrink
        })
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .into()
    } else {
      container(cont)
        .padding(padding)
        .width(if separator.vertical {
          Length::Shrink
        } else {
          Length::Fill
        })
        .height(if separator.vertical {
          Length::Fill
        } else {
          Length::Shrink
        })
        .into()
    }
  }
}

pub fn separator() -> Separator {
  Separator::default()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn default_color_keeps_subtle_alpha_without_opacity_override() {
    let color = separator().resolved_color();
    assert!((color.a - 0.08).abs() < f32::EPSILON);

    let custom = separator().color(Color::from_rgba(0.5, 0.2, 0.1, 0.4)).resolved_color();
    assert!((custom.a - 0.4).abs() < f32::EPSILON);

    let overridden = separator()
      .color(Color::from_rgba(0.5, 0.2, 0.1, 0.4))
      .opacity(0.75)
      .resolved_color();
    assert!((overridden.a - 0.75).abs() < f32::EPSILON);
  }

  #[test]
  fn line_padding_defaults_by_orientation() {
    assert_eq!(separator().resolved_padding(), [0, 12]);
    assert_eq!(separator().vertical(true).resolved_padding(), [12, 0]);
    assert_eq!(separator().circle(true).resolved_padding(), [0, 0]);
  }
}
