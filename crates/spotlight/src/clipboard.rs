use std::{
  path::PathBuf,
  process::{Command, Stdio},
  sync::{Mutex, OnceLock},
  time::{Duration, Instant},
};

use slowshell_core::Store;
use slowshell_widgets::truncate;

use crate::{SpotlightAction, SpotlightActionDef, SpotlightItem};

const MAX_TITLE: usize = 72;

#[derive(Clone)]
struct Row {
  line: String,
  preview: String,
  is_image: bool,
}

type RowsCache = Option<(Instant, u64, Vec<Row>)>;

static ROWS: OnceLock<Mutex<RowsCache>> = OnceLock::new();

pub fn invalidate_cache() {
  if let Some(cache) = ROWS.get() {
    *cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
  }
}

fn is_binary_preview(preview: &str) -> bool {
  preview.starts_with("[[ binary data")
}

fn is_binary_line(line: &str) -> bool {
  line
    .split_once('\t')
    .is_some_and(|(_, preview)| is_binary_preview(preview))
}

fn binary_mime(line: &str) -> Option<&'static str> {
  if !is_binary_line(line) {
    return None;
  }
  let (_, preview) = line.split_once('\t')?;
  preview
    .split(|c: char| !c.is_ascii_alphanumeric())
    .find_map(|token| match token.to_ascii_lowercase().as_str() {
      "png" => Some("image/png"),
      "jpg" | "jpeg" => Some("image/jpeg"),
      "gif" => Some("image/gif"),
      "webp" => Some("image/webp"),
      _ => None,
    })
}

pub fn search_clipboard(query: &str, _store: &Store) -> Vec<SpotlightItem> {
  let q = query.trim().to_lowercase();

  rows()
    .into_iter()
    .filter(|row| {
      q.is_empty()
        || row.preview.to_lowercase().contains(&q)
        || row.line.to_lowercase().contains(&q)
    })
    .map(|row| {
      let (title, subtitle) = if row.is_image {
        let dims = row
          .preview
          .split_whitespace()
          .find(|t| t.contains('x') && t.bytes().all(|b| b.is_ascii_digit() || b == b'x'))
          .map(ToString::to_string);
        let mime = row
          .preview
          .split_whitespace()
          .filter(|t| t.bytes().all(|b| b.is_ascii_alphanumeric()))
          .find(|t| {
            matches!(
              t.to_lowercase().as_str(),
              "png" | "jpg" | "jpeg" | "gif" | "webp"
            )
          })
          .map(ToString::to_string);
        (
          "Image".to_string(),
          dims
            .map(|d| match &mime {
              Some(m) => format!("{m} · {d}"), // cool dot: ·
              None => d,
            })
            .unwrap_or_else(|| mime.unwrap_or_else(|| "image".to_string())),
        )
      } else {
        (
          truncate(&row.preview, MAX_TITLE),
          format!("{} chars", row.preview.chars().count()),
        )
      };

      SpotlightItem {
        image: None,
        image_bytes: None,
        image_icon: Some(
          if row.is_image {
            "image-x-generic-symbolic"
          } else {
            "edit-paste-symbolic"
          }
          .into(),
        ),
        title,
        subtitle: Some(subtitle),
        subtext: Some("[Enter] Copy".into()),
        tags: Some(vec![if row.is_image { "Image" } else { "Text" }.into()]),
        actions: vec![SpotlightActionDef {
          title: Some("Copy".into()),
          action: SpotlightAction::Clip(row.line),
        }],
      }
    })
    .collect()
}

pub fn copy(line: &str) {
  invalidate_cache();
  let line = line.to_string();
  let mime = binary_mime(&line);

  let _ = std::thread::Builder::new()
    .name("slowshell-clip-copy".into())
    .spawn(move || {
      let Ok(mut decode) = Command::new("cliphist")
        .arg("decode")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
      else {
        return;
      };

      if let Some(mut stdin) = decode.stdin.take() {
        use std::io::Write;
        let _ = writeln!(stdin, "{line}");
      }

      let Ok(decoded) = decode.wait_with_output() else {
        return;
      };
      if !decoded.status.success() {
        return;
      }

      let mut wl_copy_cmd = Command::new("wl-copy");
      if let Some(mime) = mime {
        wl_copy_cmd.args(["-t", mime]);
      }

      let Ok(mut wl_copy) = wl_copy_cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
      else {
        return;
      };

      if let Some(mut stdin) = wl_copy.stdin.take() {
        use std::io::Write;
        let _ = stdin.write_all(&decoded.stdout);
      }
      let _ = wl_copy.wait();
    });
}

fn rows() -> Vec<Row> {
  const TTL: Duration = Duration::from_secs(1);

  let cache = ROWS.get_or_init(|| Mutex::new(None));
  let now = Instant::now();
  let current_version = version();

  if let Some((at, cached_version, rows)) = cache
    .lock()
    .unwrap_or_else(|e| e.into_inner())
    .as_ref()
    && *cached_version == current_version
    && now.duration_since(*at) < TTL
  {
    return rows.clone();
  }

  let fresh = load_rows();
  *cache.lock().unwrap_or_else(|e| e.into_inner()) = Some((now, current_version, fresh.clone()));
  fresh
}

fn load_rows() -> Vec<Row> {
  let output = match Command::new("cliphist")
    .arg("list")
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .output()
  {
    Ok(out) if out.status.success() => out.stdout,
    _ => return Vec::new(),
  };

  let mut rows = Vec::new();
  for line in String::from_utf8_lossy(&output).lines() {
    match line.split_once('\t') {
      Some((id, preview)) if !id.is_empty() && !preview.is_empty() => {
        rows.push(Row {
          line: line.to_string(),
          preview: preview.to_string(),
          is_image: is_binary_preview(preview),
        });
      }
      _ => {}
    }
  }
  rows
}

pub fn version() -> u64 {
  db_paths()
    .find_map(|p| std::fs::metadata(&p).and_then(|m| m.modified()).ok())
    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
    .map(|d| d.as_nanos() as u64)
    .unwrap_or(0)
}

fn db_paths() -> impl Iterator<Item = PathBuf> {
  let cache_dir = std::env::var_os("XDG_CACHE_HOME")
    .filter(|v| !v.is_empty())
    .map(PathBuf::from)
    .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")));
  std::iter::once(cache_dir.map(|c| c.join("cliphist").join("db"))).flatten()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn binary_line_and_mime_detection() {
    assert!(!is_binary_line("42\thello [[ binary data 10 KiB png ]]"));
    assert!(is_binary_line("42\t[[ binary data 10 KiB png 100x100 ]]"));
    assert_eq!(
      binary_mime("42\t[[ binary data 10 KiB png 100x100 ]]"),
      Some("image/png")
    );
    assert_eq!(
      binary_mime("42\t[[ binary data 10 KiB jpeg 100x100 ]]"),
      Some("image/jpeg")
    );
    assert_eq!(
      binary_mime("42\t[[ binary data 10 KiB jpg 100x100 ]]"),
      Some("image/jpeg")
    );
    assert_eq!(
      binary_mime("42\t[[ binary data 10 KiB gif 100x100 ]]"),
      Some("image/gif")
    );
    assert_eq!(
      binary_mime("42\t[[ binary data 10 KiB webp 100x100 ]]"),
      Some("image/webp")
    );
    assert_eq!(binary_mime("42\t[[ binary data 10 KiB bmp 100x100 ]]"), None);
    assert_eq!(binary_mime("42\t[[ binary data 10 KiB png ]]"), Some("image/png"));
    assert_eq!(binary_mime("42\tplain text png"), None);
  }
}
