use std::sync::{Arc, Mutex};

use slowshell_plugin_abi::{Context, StoreCallbackBox, TypeKey};

use crate::state::PluginScope;

struct Subscriber {
  key: TypeKey,
  plugin_id: String,
  callback: StoreCallbackBox,
}

fn subscribers() -> &'static Mutex<Vec<Arc<Subscriber>>> {
  static SUBSCRIBERS: std::sync::OnceLock<Mutex<Vec<Arc<Subscriber>>>> = std::sync::OnceLock::new();
  SUBSCRIBERS.get_or_init(|| Mutex::new(Vec::new()))
}

pub(crate) fn subscribe(key: TypeKey, plugin_id: String, callback: StoreCallbackBox) {
  subscribers().lock().unwrap().push(Arc::new(Subscriber {
    key,
    plugin_id,
    callback,
  }));
}

pub(crate) fn notify(key: TypeKey) -> bool {
  let snapshot = subscribers().lock().unwrap().clone();

  let ctx = Context::new(crate::host::host());
  let mut notified = false;
  for subscriber in &snapshot {
    if subscriber.key == key {
      let _scope = PluginScope::enter(&subscriber.plugin_id);
      subscriber.callback.notify(&ctx);
      notified = true;
    }
  }

  notified
}

#[cfg(test)]
mod tests {
  use std::sync::atomic::{AtomicUsize, Ordering};

  use abi_stable::sabi_trait::TD_Opaque;
  use slowshell_plugin_abi::StoreCallback;

  use super::*;

  struct CountCallback(Arc<AtomicUsize>);

  impl StoreCallback for CountCallback {
    fn notify(&self, _ctx: &Context<'_>) {
      self.0.fetch_add(1, Ordering::SeqCst);
    }
  }

  struct ReentrantCallback {
    notify_key: TypeKey,
    subscribe_key: TypeKey,
    followup_calls: Arc<AtomicUsize>,
    nested_notified: Arc<AtomicUsize>,
  }

  impl StoreCallback for ReentrantCallback {
    fn notify(&self, _ctx: &Context<'_>) {
      if notify(self.notify_key) {
        self.nested_notified.fetch_add(1, Ordering::SeqCst);
      }
      subscribe(
        self.subscribe_key,
        "test".into(),
        StoreCallbackBox::from_value(CountCallback(Arc::clone(&self.followup_calls)), TD_Opaque),
      );
    }
  }

  #[test]
  fn notify_is_reentrant_safe_and_preserves_subscribers() {
    struct OuterKey;
    struct NestedKey;
    struct ReentrantSubscribeKey;

    let outer_key = TypeKey::of::<OuterKey>();
    let nested_key = TypeKey::of::<NestedKey>();
    let reentrant_key = TypeKey::of::<ReentrantSubscribeKey>();

    let nested_calls = Arc::new(AtomicUsize::new(0));
    let nested_notified = Arc::new(AtomicUsize::new(0));
    let followup_calls = Arc::new(AtomicUsize::new(0));

    subscribe(
      nested_key,
      "test".into(),
      StoreCallbackBox::from_value(CountCallback(Arc::clone(&nested_calls)), TD_Opaque),
    );
    subscribe(
      outer_key,
      "test".into(),
      StoreCallbackBox::from_value(
        ReentrantCallback {
          notify_key: nested_key,
          subscribe_key: reentrant_key,
          followup_calls: Arc::clone(&followup_calls),
          nested_notified: Arc::clone(&nested_notified),
        },
        TD_Opaque,
      ),
    );

    assert!(notify(outer_key));
    assert_eq!(nested_notified.load(Ordering::SeqCst), 1);
    assert_eq!(nested_calls.load(Ordering::SeqCst), 1);

    assert!(notify(reentrant_key));
    assert_eq!(followup_calls.load(Ordering::SeqCst), 1);
  }
}
