use std::{
  collections::HashMap,
  os::fd::OwnedFd,
  path::PathBuf,
  sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
  },
  time::{Duration, Instant},
};

use slowshell_commons::notifications::{
  NotificationCmd, NotificationImage, NotificationItem, NotificationSettings,
  SharedNotificationState, close_reason,
};
use zbus::{Connection, zvariant::Value};

use crate::lifecycle::ServiceSlot;

pub(crate) struct GlobalNotifications {
  shared: SharedNotificationState,
  slot: ServiceSlot<NotificationCmd>,
}

static GLOBAL: std::sync::OnceLock<GlobalNotifications> = std::sync::OnceLock::new();

fn global() -> &'static GlobalNotifications {
  use slowshell_commons::notifications::NotificationState;
  use std::sync::Arc;

  GLOBAL.get_or_init(|| {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();

    GlobalNotifications {
      shared: Arc::new(NotificationState::new(cmd_tx)),
      slot: ServiceSlot::new(cmd_rx),
    }
  })
}

pub fn shared() -> SharedNotificationState {
  global().shared.clone()
}

pub fn ensure(store: &mut slowshell_core::Store) -> SharedNotificationState {
  let global = global();
  store.insert(global.shared.clone());

  if let Some(cmd_rx) = global.slot.take() {
    if slowshell_commons::notifications::NotificationSettings::from_store(store) {
      let notify =
        crate::lifecycle::watch_notify(store, slowshell_commons::notifications::NOTIF_CHANGED);
      global.shared.new_notify_fd(notify);
      run(global.shared.clone(), cmd_rx, None);
    } else {
      global.slot.restore(cmd_rx);
    }
  }

  global.shared.clone()
}

pub fn running() -> bool {
  global().slot.running()
}

static NEXT_ID: AtomicU32 = AtomicU32::new(1);
static NEXT_LOCAL_ID: AtomicU32 = AtomicU32::new(2_000_000);

const LOCAL_TIMEOUT_MS: u64 = 15_000;

pub fn notify_local(
  store: &mut slowshell_core::Store,
  summary: impl Into<String>,
  body: impl Into<String>,
) -> Option<u32> {
  if !NotificationSettings::from_store(store) {
    return None;
  }

  let shared = ensure(store);
  let id = NEXT_LOCAL_ID.fetch_add(1, Ordering::Relaxed);
  shared.push(
    NotificationItem {
      id,
      app_name: "Slowshell".to_string(),
      app_icon: None,
      image: None,
      summary: summary.into(),
      body: body.into(),
      actions: Vec::new(),
      urgency: 2,
      created_at: Instant::now(),
      plugin: None,
    },
    LOCAL_TIMEOUT_MS,
  );

  Some(id)
}

pub struct NotificationServer {
  shared: SharedNotificationState,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl NotificationServer {
  #[zbus(signal)]
  async fn notification_replied(
    ctxt: &zbus::object_server::SignalEmitter<'_>,
    id: u32,
    text: &str,
  ) -> zbus::Result<()>;

  async fn notify(
    &self,
    app_name: String,
    replaces_id: u32,
    app_icon: String,
    summary: String,
    body: String,
    actions: Vec<String>,
    hints: HashMap<String, Value<'_>>,
    expire_timeout: i32,
  ) -> zbus::fdo::Result<u32> {
    let id = if replaces_id != 0 {
      replaces_id
    } else {
      NEXT_ID.fetch_add(1, Ordering::SeqCst)
    };

    let urgency = hints
      .get("urgency")
      .and_then(|v| match v {
        Value::U8(u) => Some(*u),
        _ => None,
      })
      .unwrap_or(1);

    let mut action_pairs = Vec::new();
    let mut iter = actions.into_iter();
    while let Some(key) = iter.next() {
      let label = iter.next().unwrap_or_default();
      action_pairs.push((key, label));
    }

    let image = hints
      .get("image-data")
      .and_then(image_from_hint)
      .or_else(|| hints.get("image_data").and_then(image_from_hint))
      .or_else(|| {
        hints
          .get("image-path")
          .and_then(hint_str)
          .and_then(icon_path)
          .map(NotificationImage::Path)
      })
      .or_else(|| {
        hints
          .get("image_path")
          .and_then(hint_str)
          .and_then(icon_path)
          .map(NotificationImage::Path)
      })
      .or_else(|| icon_path(&app_icon).map(NotificationImage::Path))
      .or_else(|| hints.get("icon_data").and_then(image_from_hint));

    let item = NotificationItem {
      id,
      app_name: if app_name.is_empty() {
        "Notification".to_string()
      } else {
        app_name
      },
      app_icon: if app_icon.is_empty() {
        None
      } else {
        Some(app_icon)
      },
      image,
      summary,
      body,
      actions: action_pairs,
      urgency,
      created_at: Instant::now(),
      plugin: None,
    };

    let timeout_ms = match expire_timeout {
      0 => 0,
      t if t > 0 => t as u64,
      _ => 5000,
    };

    self.shared.push(item, timeout_ms);

    Ok(id)
  }

  async fn close_notification(&self, id: u32) -> zbus::fdo::Result<()> {
    let _ = self
      .shared
      .cmd_tx
      .send(NotificationCmd::CloseNotification(id));
    Ok(())
  }

  async fn get_capabilities(&self) -> zbus::fdo::Result<Vec<String>> {
    Ok(vec![
      "body".to_string(),
      "actions".to_string(),
      "icon-static".to_string(),
      "persistence".to_string(),
    ])
  }

  async fn get_server_information(&self) -> zbus::fdo::Result<(String, String, String, String)> {
    Ok((
      "slowshell".to_string(),
      "slowshell".to_string(),
      "0.1.0".to_string(),
      "1.2".to_string(),
    ))
  }
}

pub fn run(
  shared: SharedNotificationState,
  mut cmd_rx: tokio::sync::mpsc::UnboundedReceiver<NotificationCmd>,
  notify: Option<OwnedFd>,
) {
  if notify.is_some() {
    shared.new_notify_fd(notify);
  }
  crate::shared_runtime().spawn(async move {
    loop {
      match notif_loop(&shared, &mut cmd_rx).await {
        Ok(()) => break,
        Err(e) => {
          eprintln!("[notifications] dbus service error: {e}");
          tokio::time::sleep(Duration::from_millis(2000)).await;
        }
      }
    }
  });
}

async fn notif_loop(
  shared: &SharedNotificationState,
  cmd_rx: &mut tokio::sync::mpsc::UnboundedReceiver<NotificationCmd>,
) -> miette::Result<()> {
  let server = NotificationServer {
    shared: shared.clone(),
  };

  use miette::IntoDiagnostic;

  let conn = zbus::connection::Builder::session()
    .into_diagnostic()?
    .name("org.freedesktop.Notifications")
    .into_diagnostic()?
    .serve_at("/org/freedesktop/Notifications", server)
    .into_diagnostic()?
    .build()
    .await
    .into_diagnostic()?;

  let mut next_expiry_token: u64 = 0;
  let mut expiry_tasks: HashMap<u32, (u64, tokio::task::AbortHandle)> = HashMap::new();

  while let Some(cmd) = cmd_rx.recv().await {
    match cmd {
      NotificationCmd::DismissPopup(id) => {
        if let Some((_, handle)) = expiry_tasks.remove(&id) {
          handle.abort();
        }
        if drop_popup(shared, id) {
          notify_closed(&conn, id, close_reason::DISMISSED).await;
        }
      }
      NotificationCmd::DismissHistory(id) => {
        if let Some((_, handle)) = expiry_tasks.remove(&id) {
          handle.abort();
        }
        let dropped = {
          let mut guard = shared.state.lock().unwrap();
          let state = Arc::make_mut(&mut guard);
          state.history.retain(|n| n.id != id);
          let before = state.popups.len();
          state.popups.retain(|n| n.id != id);
          before != state.popups.len()
        };
        if dropped {
          notify_closed(&conn, id, close_reason::DISMISSED).await;
        }
      }
      NotificationCmd::ClearAll => {
        for (_, (_, handle)) in expiry_tasks.drain() {
          handle.abort();
        }
        let ids = {
          let mut guard = shared.state.lock().unwrap();
          let state = Arc::make_mut(&mut guard);
          let ids: Vec<u32> = state.popups.iter().map(|n| n.id).collect();
          state.history.clear();
          state.popups.clear();
          state.unread_count = 0;
          ids
        };
        for id in ids {
          notify_closed(&conn, id, close_reason::DISMISSED).await;
        }
      }
      NotificationCmd::ToggleDnd => {
        let current = shared.dnd.load(Ordering::Relaxed);
        shared.dnd.store(!current, Ordering::Relaxed);
        if !current {
          for (_, (_, handle)) in expiry_tasks.drain() {
            handle.abort();
          }
          notify_all_closed(shared, &conn).await;
        }
      }
      NotificationCmd::SetDnd(dnd) => {
        shared.dnd.store(dnd, Ordering::Relaxed);
        if dnd {
          for (_, (_, handle)) in expiry_tasks.drain() {
            handle.abort();
          }
          notify_all_closed(shared, &conn).await;
        }
      }
      NotificationCmd::InvokeAction(id, action_key) => {
        if let Some((_, handle)) = expiry_tasks.remove(&id) {
          handle.abort();
        }
        notify_action_invoked(&conn, id, &action_key).await;
        if drop_popup(shared, id) {
          notify_closed(&conn, id, close_reason::DISMISSED).await;
        }
      }
      NotificationCmd::InvokeActionWithText(id, action_key, text) => {
        if let Some((_, handle)) = expiry_tasks.remove(&id) {
          handle.abort();
        }
        notify_action_invoked(&conn, id, &action_key).await;
        notify_replied(&conn, id, &text).await;
        if drop_popup(shared, id) {
          notify_closed(&conn, id, close_reason::DISMISSED).await;
        }
      }
      NotificationCmd::ExpireAfter(id, millis) => {
        if let Some((_, prev)) = expiry_tasks.remove(&id) {
          prev.abort();
        }
        next_expiry_token = next_expiry_token.wrapping_add(1);
        let token = next_expiry_token;
        let cmd_tx = shared.cmd_tx.clone();
        let handle = tokio::spawn(async move {
          tokio::time::sleep(Duration::from_millis(millis)).await;
          let _ = cmd_tx.send(NotificationCmd::ExpirePopup(id, token));
        });
        expiry_tasks.insert(id, (token, handle.abort_handle()));
      }
      NotificationCmd::ExpirePopup(id, token) => {
        let matches_token = expiry_tasks
          .get(&id)
          .is_some_and(|(current_token, _)| *current_token == token);
        if !matches_token {
          continue;
        }
        expiry_tasks.remove(&id);
        if drop_popup(shared, id) {
          notify_closed(&conn, id, close_reason::EXPIRED).await;
        }
      }
      NotificationCmd::CloseNotification(id) => {
        if let Some((_, handle)) = expiry_tasks.remove(&id) {
          handle.abort();
        }
        if drop_popup(shared, id) {
          notify_closed(&conn, id, close_reason::CLOSED).await;
        }
      }
    }
    shared.bump();
  }

  for (_, (_, handle)) in expiry_tasks.drain() {
    handle.abort();
  }

  Ok(())
}

fn drop_popup(shared: &SharedNotificationState, id: u32) -> bool {
  let mut guard = shared.state.lock().unwrap();
  let state = Arc::make_mut(&mut guard);
  let before = state.popups.len();
  state.popups.retain(|n| n.id != id);
  before != state.popups.len()
}

async fn notify_all_closed(shared: &SharedNotificationState, conn: &Connection) {
  let ids: Vec<u32> = {
    let mut guard = shared.state.lock().unwrap();
    let state = Arc::make_mut(&mut guard);
    let ids: Vec<u32> = state.popups.iter().map(|n| n.id).collect();
    state.popups.clear();
    ids
  };
  for id in ids {
    notify_closed(conn, id, close_reason::DISMISSED).await;
  }
}

async fn notify_action_invoked(conn: &Connection, id: u32, action_key: &str) {
  let _: zbus::Result<()> = conn
    .emit_signal(
      None::<&str>,
      "/org/freedesktop/Notifications",
      "org.freedesktop.Notifications",
      "ActionInvoked",
      &(id, action_key),
    )
    .await;
}

async fn notify_replied(conn: &Connection, id: u32, text: &str) {
  let _: zbus::Result<()> = conn
    .emit_signal(
      None::<&str>,
      "/org/freedesktop/Notifications",
      "org.freedesktop.Notifications",
      "NotificationReplied",
      &(id, text),
    )
    .await;
}

async fn notify_closed(conn: &Connection, id: u32, reason: u32) {
  let _: zbus::Result<()> = conn
    .emit_signal(
      None::<&str>,
      "/org/freedesktop/Notifications",
      "org.freedesktop.Notifications",
      "NotificationClosed",
      &(id, reason),
    )
    .await;
}

fn hint_str<'a>(value: &'a Value<'_>) -> Option<&'a str> {
  match value {
    Value::Str(text) => Some(text.as_str()),
    _ => None,
  }
}

fn icon_path(value: &str) -> Option<PathBuf> {
  let path = value.strip_prefix("file://").unwrap_or(value);
  let path = PathBuf::from(path);
  if path.is_absolute() { Some(path) } else { None }
}

fn value_int(value: &Value<'_>) -> Option<i64> {
  Some(match value {
    Value::I16(n) => i64::from(*n),
    Value::I32(n) => i64::from(*n),
    Value::I64(n) => *n,
    Value::U8(n) => i64::from(*n),
    Value::U16(n) => i64::from(*n),
    Value::U32(n) => i64::from(*n),
    Value::U64(n) => i64::try_from(*n).ok()?,
    _ => return None,
  })
}

fn value_bool(value: &Value<'_>) -> Option<bool> {
  match value {
    Value::Bool(flag) => Some(*flag),
    _ => None,
  }
}

fn image_from_hint(value: &Value<'_>) -> Option<NotificationImage> {
  let Value::Structure(structure) = value else {
    return None;
  };
  let fields = structure.fields();

  let width = usize::try_from(value_int(fields.first()?)?).ok()?;
  let height = usize::try_from(value_int(fields.get(1)?)?).ok()?;
  let stride = usize::try_from(value_int(fields.get(2)?)?).ok()?;
  let has_alpha = value_bool(fields.get(3)?)?;
  let bits_per_sample = value_int(fields.get(4)?)?;
  let channels = usize::try_from(value_int(fields.get(5)?)?).ok()?;

  if !(1..=4096).contains(&width)
    || !(1..=4096).contains(&height)
    || bits_per_sample != 8
    || !(3..=4).contains(&channels)
  {
    return None;
  }

  let row_bytes = width.checked_mul(channels)?;
  let stride = stride.max(row_bytes);
  let required = height
    .checked_sub(1)?
    .checked_mul(stride)?
    .checked_add(row_bytes)?;

  let Value::Array(data) = fields.get(6)? else {
    return None;
  };
  if data.inner().len() < required {
    return None;
  }

  let bytes: Vec<u8> = data
    .inner()
    .iter()
    .filter_map(|byte| match byte {
      Value::U8(byte) => Some(*byte),
      _ => None,
    })
    .collect();
  if bytes.len() < required {
    return None;
  }

  let out_len = width.checked_mul(height)?.checked_mul(4)?;
  let mut pixels = Vec::with_capacity(out_len);
  for row in 0..height {
    let start = row * stride;
    let line = bytes.get(start..start + row_bytes)?;
    for column in 0..width {
      let pixel = &line[column * channels..column * channels + channels];
      pixels.extend_from_slice(&pixel[0..3]);
      pixels.push(if has_alpha && channels >= 4 {
        pixel[3]
      } else {
        255
      });
    }
  }

  Some(NotificationImage::Rgba {
    width: width as u32,
    height: height as u32,
    pixels,
  })
}
