use std::{
  collections::HashMap,
  os::fd::{AsRawFd, OwnedFd},
  path::PathBuf,
  sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
  },
  time::Instant,
};

pub const NOTIF_CHANGED: &str = "component/notifications.changed";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotificationSettings {
  pub enabled: bool,
}

impl Default for NotificationSettings {
  fn default() -> Self {
    Self { enabled: true }
  }
}

impl NotificationSettings {
  pub fn from_store(store: &slowshell_core::Store) -> bool {
    store
      .borrow::<NotificationSettings>()
      .map(|settings| settings.enabled)
      .unwrap_or(true)
  }
}

#[derive(Debug, Clone)]
pub enum NotificationImage {
  Rgba {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
  },
  Path(PathBuf),
}

#[derive(Debug, Clone)]
pub struct NotificationItem {
  pub id: u32,
  pub app_name: String,
  pub app_icon: Option<String>,
  pub image: Option<NotificationImage>,
  pub summary: String,
  pub body: String,
  pub actions: Vec<(String, String)>,
  pub urgency: u8,
  pub created_at: Instant,
  pub plugin: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct NotificationStoreInner {
  pub history: Vec<NotificationItem>,
  pub popups: Vec<NotificationItem>,
  pub unread_count: usize,
}

#[derive(Debug, Clone)]
pub enum NotificationCmd {
  DismissPopup(u32),
  DismissHistory(u32),
  ClearAll,
  ToggleDnd,
  SetDnd(bool),
  InvokeAction(u32, String),
  InvokeActionWithText(u32, String, String),
  ExpireAfter(u32, u64),
  ExpirePopup(u32, u64),
  CloseNotification(u32),
}

pub mod close_reason {
  pub const EXPIRED: u32 = 1;
  pub const DISMISSED: u32 = 2;
  pub const CLOSED: u32 = 3;
  pub const UNDEFINED: u32 = 4;
}

pub struct NotificationState {
  pub dnd: AtomicBool,
  pub state: Mutex<Arc<NotificationStoreInner>>,
  pub ui: Mutex<Arc<NotificationUi>>,
  pub revision: AtomicU64,
  pub cmd_tx: tokio::sync::mpsc::UnboundedSender<NotificationCmd>,
  notify_fd: Mutex<Option<OwnedFd>>,
}

impl NotificationState {
  pub fn new(cmd_tx: tokio::sync::mpsc::UnboundedSender<NotificationCmd>) -> Self {
    Self {
      dnd: AtomicBool::new(false),
      state: Mutex::new(Arc::new(NotificationStoreInner::default())),
      ui: Mutex::new(Arc::new(NotificationUi::default())),
      revision: AtomicU64::new(0),
      cmd_tx,
      notify_fd: Mutex::new(None),
    }
  }

  pub fn new_notify_fd(&self, fd: Option<OwnedFd>) {
    *self.notify_fd.lock().unwrap() = fd;
  }

  pub fn push(&self, item: NotificationItem, timeout_ms: u64) {
    let id = item.id;
    let is_dnd = self.dnd.load(Ordering::Relaxed);

    {
      let mut guard = self.state.lock().unwrap();
      let state = Arc::make_mut(&mut guard);
      let before = state.history.len();
      state.history.retain(|n| n.id != id);
      let replaced = state.history.len() != before;
      state.history.insert(0, item.clone());
      if !replaced || state.unread_count == 0 {
        state.unread_count += 1;
      }

      if !is_dnd {
        state.popups.retain(|n| n.id != id);
        state.popups.push(item);
      }
    }

    self.bump();

    if timeout_ms > 0 {
      let _ = self
        .cmd_tx
        .send(NotificationCmd::ExpireAfter(id, timeout_ms));
    }
  }

  pub fn bump(&self) {
    self.revision.fetch_add(1, Ordering::SeqCst);

    if let Ok(guard) = self.notify_fd.lock()
      && let Some(fd) = guard.as_ref()
    {
      let byte = [1u8];
      unsafe {
        libc::write(fd.as_raw_fd(), byte.as_ptr() as *const libc::c_void, 1);
      }
    }
  }
}

#[derive(Debug, Clone, Default)]
pub struct NotificationUi {
  pub replies: HashMap<u32, String>,
}

pub type SharedNotificationState = Arc<NotificationState>;

pub fn reply_action_key(item: &NotificationItem) -> Option<String> {
  item
    .actions
    .iter()
    .find(|(key, _)| {
      let k = key.to_lowercase();
      k == "inline-reply" || k == "reply"
    })
    .map(|(key, _)| key.clone())
}

#[derive(Clone, Default)]
pub struct NotificationPayload {
  pub id: u32,
  pub key: Option<String>,
  pub text: Option<String>,
}
