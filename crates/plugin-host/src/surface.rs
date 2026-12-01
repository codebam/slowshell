use std::time::Duration;

use slowshell_core::{
  Store,
  listeners::{FdHandle, ListenerAction},
  types::Ustr,
};
use slowshell_plugin_abi::Event as AbiEvent;

use crate::{
  events::{event_from_action, payload_event, widget_from_payload},
  state::{PluginCalls, next_instance_id},
};

pub(crate) struct SurfaceRuntime {
  event_name: Ustr,
  timers: Vec<(i32, u32, bool)>,
  fds: Vec<(i32, u32)>,
}

impl SurfaceRuntime {
  pub(crate) fn new(prefix: &str) -> Self {
    let instance = next_instance_id();
    Self {
      event_name: format!("{prefix}/plugin.{instance}").into(),
      timers: Vec::new(),
      fds: Vec::new(),
    }
  }

  pub(crate) fn event_name(&self) -> &Ustr {
    &self.event_name
  }

  pub(crate) fn apply_calls(&mut self, store: &mut Store, calls: PluginCalls) -> bool {
    let redraw = calls.redraw;

    let Some(handle) = store.borrow::<FdHandle>() else {
      return redraw;
    };

    for (millis, repeating, tag) in calls.timers {
      let duration = Duration::from_millis(millis as u64);
      let result = if repeating {
        handle.set_named_interval(duration, self.event_name.clone())
      } else {
        handle.set_named_timer(duration, self.event_name.clone())
      };

      if let Ok(fd) = result {
        self.timers.push((fd, tag, repeating));
      }
    }

    for (fd, action) in calls.fds {
      handle.watch_raw(
        fd,
        nix::sys::epoll::EpollFlags::EPOLLIN,
        ListenerAction::Signal {
          name: self.event_name.clone(),
          fd,
        },
      );
      self.fds.push((fd, action));
    }

    redraw
  }

  pub(crate) fn clear(&mut self, store: &Store) {
    let Some(handle) = store.borrow::<FdHandle>() else {
      return;
    };

    for (fd, _, _) in self.timers.drain(..) {
      handle.stop_timer(fd);
    }
    for (fd, _) in self.fds.drain(..) {
      handle.stop_timer(fd);
    }
  }

  pub(crate) fn resolve_event(&mut self, event: &ListenerAction) -> (AbiEvent, bool) {
    let targeted = match event {
      ListenerAction::Timer { name, .. }
      | ListenerAction::Signal { name, .. }
      | ListenerAction::Payload { name, .. } => &**name == &*self.event_name,
      _ => false,
    };

    if targeted {
      if let ListenerAction::Payload { name, payload } = event {
        if let Some(widget_event) = widget_from_payload(payload) {
          return (AbiEvent::Widget(widget_event), true);
        }
        return (payload_event(name, payload), true);
      }

      let abi_event = match event {
        ListenerAction::Signal { fd, .. } => {
          let action = self
            .fds
            .iter()
            .find(|(registered, _)| registered == fd)
            .map(|(_, action)| *action)
            .unwrap_or(0);
          AbiEvent::Fd { action, fd: *fd }
        }
        ListenerAction::Timer { fd, .. } => {
          let tag = self
            .timers
            .iter()
            .position(|(registered, _, _)| registered == fd)
            .map(|idx| {
              let (_, tag, repeating) = self.timers[idx];
              if !repeating {
                self.timers.remove(idx);
              }
              tag
            })
            .unwrap_or(0);
          AbiEvent::Tick { tag, fd: *fd }
        }
        _ => AbiEvent::Tick { tag: 0, fd: -1 },
      };
      return (abi_event, true);
    }

    (event_from_action(event), false)
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use slowshell_core::listeners::FdHandle;

  #[test]
  fn resolve_event_removes_oneshot_timers_and_retains_intervals() {
    let (tx, _rx) = std::sync::mpsc::channel();
    let (_, wake) = nix::unistd::pipe().unwrap();
    let mut store = Store::new();
    store.insert(FdHandle::new(tx, wake));

    let mut rt = SurfaceRuntime::new("component");
    rt.apply_calls(
      &mut store,
      PluginCalls {
        timers: vec![(10, false, 11), (10, true, 22)],
        fds: Vec::new(),
        redraw: false,
      },
    );
    assert_eq!(rt.timers.len(), 2);

    let oneshot_fd = rt.timers[0].0;
    let interval_fd = rt.timers[1].0;
    let event_name = rt.event_name().clone();

    let (ev, targeted) = rt.resolve_event(&ListenerAction::Timer {
      name: event_name.clone(),
      fd: oneshot_fd,
    });
    assert!(targeted);
    assert!(matches!(ev, AbiEvent::Tick { tag: 11, fd } if fd == oneshot_fd));
    assert_eq!(rt.timers.len(), 1);

    let (ev, targeted) = rt.resolve_event(&ListenerAction::Timer {
      name: event_name,
      fd: interval_fd,
    });
    assert!(targeted);
    assert!(matches!(ev, AbiEvent::Tick { tag: 22, fd } if fd == interval_fd));
    assert_eq!(rt.timers.len(), 1);

    rt.clear(&store);
    assert!(rt.timers.is_empty());
  }
}
