use std::{
  collections::{HashMap, HashSet},
  path::{Path, PathBuf},
  sync::{LazyLock, Mutex, OnceLock},
};

use iced::{
  Color, Element, Length,
  widget::{image, svg},
};
use iced_exwlshell::reexport::core::svg::Data as SvgData;
use resvg::{tiny_skia, usvg};
use slowshell_core::types::Ustr;

static FALLBACK_IMAGE: LazyLock<svg::Handle> =
  LazyLock::new(|| svg::Handle::from_memory(include_bytes!("../../../assets/fallback.svg")));
static ICON_THEME: OnceLock<String> = OnceLock::new();
static INSTALLED_THEMES: OnceLock<HashSet<String>> = OnceLock::new();

#[derive(Clone)]
enum IconAsset {
  Svg(svg::Handle),
  Png(image::Handle),
}

const MAX_ICON_ASSET_CACHE: usize = 1024;
const MAX_SVG_RASTER_CACHE: usize = 512;
const MAX_BYTE_CACHE: usize = 256;
const MAX_PIXMAP_CACHE: usize = 256;

type IconAssetCache = Mutex<HashMap<(Ustr, u16), Option<IconAsset>>>;
static ICON_ASSET_CACHE: OnceLock<IconAssetCache> = OnceLock::new();

type SvgRasterCache = Mutex<HashMap<(u64, u16, Option<[u8; 4]>), Option<image::Handle>>>;
static SVG_RASTER_CACHE: OnceLock<SvgRasterCache> = OnceLock::new();

fn installed_themes() -> &'static HashSet<String> {
  INSTALLED_THEMES.get_or_init(|| freedesktop_icons::list_themes().into_iter().collect())
}

fn theme() -> &'static str {
  ICON_THEME.get_or_init(|| {
    let installed = installed_themes();
    let mut candidates: Vec<String> = Vec::new();

    if let Ok(theme) = std::env::var("SLOWSHELL_ICON_THEME")
      && !theme.trim().is_empty()
    {
      candidates.push(theme);
    }

    if let Some(theme) = {
      let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")));

      let gtk_theme = config_home.and_then(|config_home| {
        read_icon_theme_ini(&config_home.join("gtk-3.0/settings.ini"))
          .or_else(|| read_icon_theme_ini(&config_home.join("gtk-4.0/settings.ini")))
      });

      gtk_theme.or_else(|| {
        std::env::var_os("HOME")
          .and_then(|home| read_icon_theme_ini(&PathBuf::from(home).join(".gtkrc-2.0")))
      })
    } {
      candidates.push(theme);
    }

    if let Some(theme) = first_installed(&candidates, installed) {
      return theme.clone();
    }

    if let Some(theme) = freedesktop_icons::default_theme_gtk()
      && installed.contains(&theme)
    {
      return theme;
    }

    for fallback in ["Adwaita", "hicolor"] {
      if installed.contains(fallback) {
        return fallback.into();
      }
    }

    candidates
      .into_iter()
      .find(|candidate| !candidate.trim().is_empty())
      .unwrap_or_else(|| "hicolor".into())
  })
}

fn first_installed<'a>(
  candidates: &'a [String],
  installed: &HashSet<String>,
) -> Option<&'a String> {
  candidates
    .iter()
    .find(|candidate| installed.contains(*candidate))
}

fn read_icon_theme_ini(path: &Path) -> Option<String> {
  let content = std::fs::read_to_string(path).ok()?;

  parse_icon_theme(&content)
}

fn parse_icon_theme(content: &str) -> Option<String> {
  for line in content.lines() {
    let line = line.trim();

    if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
      continue;
    }

    let Some((key, value)) = line.split_once('=') else {
      continue;
    };

    if key.trim() != "gtk-icon-theme-name" {
      continue;
    }

    let value = value.trim().trim_matches(|c| c == '"' || c == '\'').trim();
    if !value.is_empty() {
      return Some(value.to_string());
    }
  }

  None
}

fn lookup_w_fallback(name: &str, size: u16) -> Option<PathBuf> {
  let mut themes = vec![theme()];

  for fallback in ["Adwaita", "hicolor"] {
    if !themes.contains(&fallback) {
      themes.push(fallback);
    }
  }

  for theme in themes {
    let mut query = freedesktop_icons::lookup(name)
      .with_size(size)
      .with_theme(theme)
      .with_cache();

    if name.contains("symbolic") {
      query = query.force_svg();
    }

    if let Some(path) = query.find() {
      return Some(path);
    }
  }

  None
}

fn is_svg(path: &Path) -> bool {
  path
    .extension()
    .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
}

fn get_asset(name: &str, size: u16) -> Option<IconAsset> {
  let cache = ICON_ASSET_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
  let key = (Ustr::from(name), size);

  if let Ok(guard) = cache.lock()
    && let Some(asset) = guard.get(&key)
  {
    return asset.clone();
  }

  let asset = resolve_icon(name, size);

  if let Ok(mut guard) = cache.lock() {
    if guard.len() >= MAX_ICON_ASSET_CACHE && !guard.contains_key(&key) {
      guard.clear();
    }
    guard.insert(key, asset.clone());
  }

  asset
}

fn resolve_icon(name: &str, size: u16) -> Option<IconAsset> {
  if name.starts_with('/') {
    let path = Path::new(name);
    if !path.is_file() {
      return None;
    }
    if is_svg(path) {
      return Some(IconAsset::Svg(svg::Handle::from_path(path)));
    }
    return Some(IconAsset::Png(image::Handle::from_path(path)));
  }

  if name.starts_with("slowshell-icon") {
    let path = Path::new(name);
    if is_svg(path) {
      if let Some(handle) = builtin_svg(name) {
        return Some(IconAsset::Svg(handle));
      }
    } else if let Some(handle) = builtin_png(name) {
      return Some(IconAsset::Png(handle));
    }
  }

  let path = lookup_w_fallback(name, size)?;
  if is_svg(&path) {
    Some(IconAsset::Svg(svg::Handle::from_path(&path)))
  } else {
    Some(IconAsset::Png(image::Handle::from_path(&path)))
  }
}

fn builtin_svg(name: &str) -> Option<svg::Handle> {
  Some(match name {
    "slowshell-icon.svg" => svg::Handle::from_memory(include_bytes!("../../../assets/icon.svg")),
    "slowshell-icon-shell.svg" => {
      svg::Handle::from_memory(include_bytes!("../../../assets/icon-shell.svg"))
    }
    "slowshell-icon-filled.svg" => {
      svg::Handle::from_memory(include_bytes!("../../../assets/icon-filled.svg"))
    }
    _ => return None,
  })
}

fn builtin_png(name: &str) -> Option<image::Handle> {
  Some(match name {
    "slowshell-icon.png" => {
      image::Handle::from_bytes(include_bytes!("../../../assets/icon.png").to_vec())
    }
    "slowshell-icon-shell.png" => {
      image::Handle::from_bytes(include_bytes!("../../../assets/icon-shell.png").to_vec())
    }
    "slowshell-icon-filled.png" => {
      image::Handle::from_bytes(include_bytes!("../../../assets/icon-filled.png").to_vec())
    }
    _ => return None,
  })
}

pub struct Icon<Message> {
  names: Box<[String]>,
  size: u16,
  color: Option<Color>,
  _message: std::marker::PhantomData<Message>,
}

impl<Message> Icon<Message> {
  pub fn new(name: impl Into<String>) -> Self {
    Self {
      names: vec![name.into()].into_boxed_slice(),
      size: 16,
      color: None,
      _message: std::marker::PhantomData,
    }
  }

  pub fn any(names: impl IntoIterator<Item = impl Into<String>>) -> Self {
    Self {
      names: names.into_iter().map(Into::into).collect(),
      size: 16,
      color: None,
      _message: std::marker::PhantomData,
    }
  }

  pub fn size(mut self, size: u16) -> Self {
    self.size = size;
    self
  }

  pub fn color(mut self, color: Color) -> Self {
    self.color = Some(color);
    self
  }

  pub fn resolved_name(&self) -> Option<&str> {
    self
      .names
      .iter()
      .find(|name| get_asset(name, self.size).is_some())
      .map(String::as_str)
  }

  pub fn from_bytes(id: i32, bytes: &[u8]) -> iced::widget::image::Handle {
    get_or_create_byte_icon(id, bytes)
  }

  pub fn from_pixmap(
    address: impl Into<Ustr>,
    w: u32,
    h: u32,
    rgba: &[u8],
  ) -> iced::widget::image::Handle {
    get_or_create_pixmap_handle(address.into(), w, h, rgba)
  }

  pub fn into_element(self) -> Element<'static, Message>
  where
    Message: 'static,
  {
    let asset = self
      .names
      .iter()
      .find_map(|name| get_asset(name, self.size));
    let size = Length::Fixed(self.size as f32);

    match asset.unwrap_or_else(|| IconAsset::Svg(FALLBACK_IMAGE.clone())) {
      IconAsset::Svg(handle) => {
        if let Some(raster) = rasterized_icon(&handle, self.size, self.color) {
          return image(raster).width(size).height(size).into();
        }

        let mut widget = svg(handle).width(size).height(size);

        if let Some(color) = self.color {
          widget = widget.style(move |_, _| svg::Style { color: Some(color) });
        }

        widget.into()
      }

      IconAsset::Png(handle) => image(handle).width(size).height(size).into(),
    }
  }
}

impl<Message> From<Icon<Message>> for Element<'static, Message>
where
  Message: 'static,
{
  fn from(icon: Icon<Message>) -> Self {
    icon.into_element()
  }
}

fn rasterized_icon(handle: &svg::Handle, size: u16, color: Option<Color>) -> Option<image::Handle> {
  let size = size.max(1);
  let color = color.map(Color::into_rgba8);
  let key = (handle.id(), size, color);

  let cache = SVG_RASTER_CACHE.get_or_init(|| Mutex::new(HashMap::new()));

  if let Ok(guard) = cache.lock()
    && let Some(cached) = guard.get(&key)
  {
    return cached.clone();
  }

  let raster = render_svg(handle, size, color);

  if let Ok(mut guard) = cache.lock() {
    if guard.len() >= MAX_SVG_RASTER_CACHE && !guard.contains_key(&key) {
      guard.clear();
    }
    guard.insert(key, raster.clone());
  }

  raster
}

fn recolor_or_unpremultiply_rgba(rgba: &mut [u8], color: Option<[u8; 4]>) {
  if let Some(color) = color {
    rgba.chunks_exact_mut(4).for_each(|pixel| {
      if pixel[3] > 0 {
        pixel[0] = color[0];
        pixel[1] = color[1];
        pixel[2] = color[2];
        pixel[3] = ((pixel[3] as u16 * color[3] as u16 + 127) / 255) as u8;
      }
    });
  } else {
    rgba.chunks_exact_mut(4).for_each(|pixel| {
      let a = pixel[3] as u16;
      if a > 0 && a < 255 {
        pixel[0] = ((pixel[0] as u16 * 255 + (a / 2)) / a).min(255) as u8;
        pixel[1] = ((pixel[1] as u16 * 255 + (a / 2)) / a).min(255) as u8;
        pixel[2] = ((pixel[2] as u16 * 255 + (a / 2)) / a).min(255) as u8;
      }
    });
  }
}

fn render_svg(handle: &svg::Handle, size: u16, color: Option<[u8; 4]>) -> Option<image::Handle> {
  let pixmap = render_svg_pixmap(handle, size)?;

  let mut rgba = pixmap.take();
  recolor_or_unpremultiply_rgba(&mut rgba, color);

  Some(image::Handle::from_rgba(size as u32, size as u32, rgba))
}

fn render_svg_pixmap(handle: &svg::Handle, size: u16) -> Option<tiny_skia::Pixmap> {
  let options = usvg::Options::default();

  let tree = match handle.data() {
    SvgData::Path(path) => {
      let bytes = std::fs::read(path).ok()?;
      usvg::Tree::from_data(&bytes, &options).ok()?
    }
    SvgData::Bytes(bytes) => usvg::Tree::from_data(bytes, &options).ok()?,
  };

  let pixels = size as u32;
  let tree_size = tree.size().to_int_size().to_size();

  if tree_size.width() <= 0.0 || tree_size.height() <= 0.0 {
    return None;
  }

  let scale = pixels as f32 / tree_size.width().max(tree_size.height());
  let offset = (
    (pixels as f32 - tree_size.width() * scale) / 2.0,
    (pixels as f32 - tree_size.height() * scale) / 2.0,
  );
  let mut pixmap = tiny_skia::Pixmap::new(pixels, pixels)?;

  resvg::render(
    &tree,
    tiny_skia::Transform::from_translate(offset.0, offset.1).pre_scale(scale, scale),
    &mut pixmap.as_mut(),
  );

  Some(pixmap)
}

fn hash_bytes(bytes: &[u8]) -> u64 {
  use std::hash::{Hash, Hasher};
  let mut hasher = std::collections::hash_map::DefaultHasher::new();
  bytes.hash(&mut hasher);
  hasher.finish()
}

// stupid shit
static BYTE_CACHE: std::sync::OnceLock<
  std::sync::Mutex<HashMap<(i32, u64), iced::widget::image::Handle>>,
> = std::sync::OnceLock::new();

fn get_or_create_byte_icon(id: i32, bytes: &[u8]) -> iced::widget::image::Handle {
  let hash = hash_bytes(bytes);
  let key = (id, hash);
  let cache = BYTE_CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
  if let Ok(mut guard) = cache.lock() {
    if let Some(handle) = guard.get(&key) {
      return handle.clone();
    }
    if guard.len() >= MAX_BYTE_CACHE {
      guard.clear();
    }
    let handle = iced::widget::image::Handle::from_bytes(bytes.to_vec());
    guard.insert(key, handle.clone());
    handle
  } else {
    iced::widget::image::Handle::from_bytes(bytes.to_vec())
  }
}

static PIXMAP_CACHE: std::sync::OnceLock<Mutex<HashMap<Ustr, (u32, u32, u64, image::Handle)>>> =
  std::sync::OnceLock::new();

fn get_or_create_pixmap_handle(address: Ustr, w: u32, h: u32, rgba: &[u8]) -> image::Handle {
  let hash = hash_bytes(rgba);
  let cache = PIXMAP_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
  if let Ok(mut guard) = cache.lock() {
    if let Some((cw, ch, chash, handle)) = guard.get(&address) {
      if *cw == w && *ch == h && *chash == hash {
        return handle.clone();
      }
    }
    if guard.len() >= MAX_PIXMAP_CACHE && !guard.contains_key(&address) {
      guard.clear();
    }
    let handle = image::Handle::from_rgba(w, h, rgba.to_vec());
    guard.insert(address, (w, h, hash, handle.clone()));
    handle
  } else {
    image::Handle::from_rgba(w, h, rgba.to_vec())
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn recolor_multiplies_tint_alpha() {
    let mut rgba = [0, 0, 0, 200, 0, 0, 0, 0];
    recolor_or_unpremultiply_rgba(&mut rgba, Some([10, 20, 30, 128]));

    assert_eq!(rgba[0..3], [10, 20, 30]);
    assert_eq!(rgba[3], ((200u16 * 128 + 127) / 255) as u8);
    assert_eq!(rgba[4..8], [0, 0, 0, 0]);
  }

  #[test]
  fn unpremultiply_restores_straight_rgb() {
    // Straight (200, 100, 50) at alpha 128 -> premultiplied (~100, ~50, ~25, 128)
    let mut rgba = [100, 50, 25, 128];
    recolor_or_unpremultiply_rgba(&mut rgba, None);

    assert!(rgba[0].abs_diff(199) <= 2);
    assert!(rgba[1].abs_diff(100) <= 2);
    assert!(rgba[2].abs_diff(50) <= 2);
    assert_eq!(rgba[3], 128);
  }

  #[test]
  fn resolve_icon_rejects_missing_absolute_path() {
    assert!(resolve_icon("/nonexistent/slowshell/icon/does_not_exist.svg", 16).is_none());
  }
}
