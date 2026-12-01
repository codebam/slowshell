use std::{
  collections::HashMap,
  io::{Read, Write},
  os::{fd::AsRawFd, unix::net::UnixStream},
  time::{Duration, Instant},
};

use miette::{Context, IntoDiagnostic, Result};
use niri_ipc::state::{EventStreamState, EventStreamStatePart};
use nix::sys::epoll::EpollFlags;
use slowshell_config::Config;
use slowshell_core::{
  Monitor, Store, Window, Workspace,
  listeners::{CompositorEvent, ListenerAction, Listeners},
  types::{Ustr, Void},
};

use crate::{Compositor, CompositorState};

const GEOMETRY_TTL: Duration = Duration::from_secs(10);

fn take_line(buf: &mut Vec<u8>) -> Option<String> {
  let pos = buf.iter().position(|&b| b == b'\n')?;
  let line: Vec<u8> = buf.drain(..=pos).collect();
  let trimmed = line.strip_suffix(b"\n").unwrap_or(&line);
  let trimmed = trimmed.strip_suffix(b"\r").unwrap_or(trimmed);
  Some(String::from_utf8_lossy(trimmed).into_owned())
}

#[derive(Default)]
pub struct NiriCompositor {
  state: CompositorState,
  _state: EventStreamState,
  stream: Option<UnixStream>,
  read_buf: Vec<u8>,
  cmd_socket: Option<niri_ipc::socket::Socket>,
  geometry: HashMap<String, (u32, u32, f64)>,
  geometry_updated_at: Option<Instant>,
}

impl Compositor for NiriCompositor {
  fn state(&self) -> &CompositorState {
    &self.state
  }

  fn send_cmd(&mut self, cmd: crate::CompositorCommand) -> miette::Result<Void> {
    match cmd {
      crate::CompositorCommand::FocusWorkspace(idx) => {
        let socket = self.get_or_connect_cmd_socket()?;

        let reply = socket.send(niri_ipc::Request::Action(
          niri_ipc::Action::FocusWorkspace {
            reference: niri_ipc::WorkspaceReferenceArg::Index(idx as u8),
          },
        ));

        match reply {
          Ok(Err(e)) => Err(miette::miette!("niri failed to focus workspace: {e}")),
          Ok(Ok(_)) => Ok(Void),
          Err(e) => {
            self.cmd_socket = None;
            Err(e).into_diagnostic()
          }
        }
      }
      crate::CompositorCommand::FocusWindow(id) => {
        let socket = self.get_or_connect_cmd_socket()?;

        let reply = socket.send(niri_ipc::Request::Action(niri_ipc::Action::FocusWindow {
          id,
        }));

        match reply {
          Ok(Err(e)) => Err(miette::miette!("niri failed to focus window: {e}")),
          Ok(Ok(_)) => Ok(Void),
          Err(e) => {
            self.cmd_socket = None;
            Err(e).into_diagnostic()
          }
        }
      }
      crate::CompositorCommand::CloseWindow(id) => {
        let socket = self.get_or_connect_cmd_socket()?;

        let reply = socket.send(niri_ipc::Request::Action(niri_ipc::Action::CloseWindow {
          id: Some(id),
        }));

        match reply {
          Ok(Err(e)) => Err(miette::miette!("niri failed to close window: {e}")),
          Ok(Ok(_)) => Ok(Void),
          Err(e) => {
            self.cmd_socket = None;
            Err(e).into_diagnostic()
          }
        }
      }
      crate::CompositorCommand::KillWindow(id) => {
        let pid = self
          ._state
          .windows
          .windows
          .get(&id)
          .and_then(|window| window.pid)
          .filter(|pid| *pid > 0)
          .ok_or_else(|| miette::miette!("niri does not know the pid of window {id}"))?;

        nix::sys::signal::kill(
          nix::unistd::Pid::from_raw(pid),
          nix::sys::signal::Signal::SIGKILL,
        )
        .into_diagnostic()?;

        Ok(Void)
      }
      crate::CompositorCommand::FocusMonitor(name) => {
        let socket = self.get_or_connect_cmd_socket()?;

        let reply = socket.send(niri_ipc::Request::Action(niri_ipc::Action::FocusMonitor {
          output: name,
        }));

        match reply {
          Ok(Err(e)) => Err(miette::miette!("niri failed to focus output: {e}")),
          Ok(Ok(_)) => Ok(Void),
          Err(e) => {
            self.cmd_socket = None;
            Err(e).into_diagnostic()
          }
        }
      }
      crate::CompositorCommand::Custom(content) => {
        let socket = self.get_or_connect_cmd_socket()?;

        let reply = socket.send(niri_ipc::Request::Action(
          content
            .as_this::<niri_ipc::Action>()
            .cloned()
            .ok_or(miette::miette!(
              "niri failed to send command: unsupported action"
            ))?,
        ));

        match reply {
          Ok(Err(e)) => Err(miette::miette!("niri failed to send command: {e}")),
          Ok(Ok(_)) => Ok(Void),
          Err(e) => {
            self.cmd_socket = None;
            Err(e).into_diagnostic()
          }
        }
      }
    }
  }

  fn is_active(&self, _config: &Config) -> bool {
    std::env::var_os("NIRI_SOCKET")
      .or_else(|| std::env::var_os("NIRI_SOCKET_PATH"))
      .is_some()
  }

  fn initialize(
    &mut self,
    _config: &slowshell_config::Config,
    listeners: &mut Listeners,
  ) -> miette::Result<Void> {
    let socket_path = std::env::var_os("NIRI_SOCKET")
      .or_else(|| std::env::var_os("NIRI_SOCKET_PATH"))
      .ok_or_else(|| {
        miette::miette!("NIRI_SOCKET or NIRI_SOCKET_PATH environment variable not set")
      })?;

    let mut stream = UnixStream::connect(socket_path).into_diagnostic()?;

    let req_str = serde_json::to_string(&niri_ipc::Request::EventStream).into_diagnostic()?;
    stream
      .write_all(format!("{req_str}\n").as_bytes())
      .into_diagnostic()?;
    stream.flush().into_diagnostic()?;

    self.read_buf.clear();
    self.stream = None;

    let mut chunk = [0u8; 4096];
    let handshake_line = loop {
      if let Some(line) = take_line(&mut self.read_buf) {
        break line;
      }
      match stream.read(&mut chunk) {
        Ok(0) => return Err(miette::miette!("Niri stream closed during handshake")),
        Ok(n) => self.read_buf.extend_from_slice(&chunk[..n]),
        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
        Err(e) => return Err(e).into_diagnostic(),
      }
    };

    let reply: niri_ipc::Reply = serde_json::from_str(&handshake_line)
      .into_diagnostic()
      .context("Failed to parse handshake")?;
    if let Err(e) = reply {
      return Err(miette::miette!("Niri refused EventStream: {}", e));
    }

    self._state = niri_ipc::state::EventStreamState::default();
    while let Some(init_line) = take_line(&mut self.read_buf) {
      if let Ok(event) = serde_json::from_str::<niri_ipc::Event>(&init_line) {
        self._state.apply(event);
      }
    }

    stream
      .set_read_timeout(Some(std::time::Duration::from_millis(500)))
      .into_diagnostic()?;
    loop {
      match stream.read(&mut chunk) {
        Ok(0) => break,
        Ok(n) => {
          self.read_buf.extend_from_slice(&chunk[..n]);
          while let Some(init_line) = take_line(&mut self.read_buf) {
            if let Ok(event) = serde_json::from_str::<niri_ipc::Event>(&init_line) {
              self._state.apply(event);
            }
          }
        }
        Err(e)
          if e.kind() == std::io::ErrorKind::WouldBlock
            || e.kind() == std::io::ErrorKind::TimedOut =>
        {
          break;
        }
        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
        Err(e) => return Err(e).into_diagnostic(),
      }
    }
    stream.set_read_timeout(None).into_diagnostic()?;

    stream.set_nonblocking(true).into_diagnostic()?;

    let fd = stream.as_raw_fd();
    listeners.flag(fd, EpollFlags::EPOLLIN | EpollFlags::EPOLLET);
    listeners.action(fd, ListenerAction::UpdateCompositor(CompositorEvent::ALL));

    self.stream = Some(stream);
    self.apply_compositor_state()?;

    Ok(Void)
  }

  fn update_state(&mut self, _store: Option<&Store>) -> Result<CompositorEvent> {
    let mut eof = false;
    {
      let stream = self
        .stream
        .as_mut()
        .ok_or_else(|| miette::miette!("Stream not initialized"))?;

      let mut chunk = [0u8; 8192];
      loop {
        match stream.read(&mut chunk) {
          Ok(0) => {
            eof = true;
            break;
          }
          Ok(n) => self.read_buf.extend_from_slice(&chunk[..n]),
          Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
          Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
          Err(e) => return Err(e).into_diagnostic(),
        }
      }
    }

    let mut changed = CompositorEvent::NONE;
    while let Some(line) = take_line(&mut self.read_buf) {
      match serde_json::from_str::<niri_ipc::Event>(&line) {
        Ok(event) => {
          if !accepts(&self._state, &event) {
            eprintln!("skipping niri event for unknown workspace: {event:?}");
            continue;
          }

          changed |= event_mask(&event);
          self._state.apply(event);
        }
        Err(e) => eprintln!("[compositor] failed to parse niri event ({e}): {line}"),
      }
    }

    if eof {
      self.stream = None;
      return Err(miette::miette!("Niri stream closed (EOF)"));
    }

    if changed.is_empty() {
      return Ok(CompositorEvent::NONE);
    }

    self.apply_compositor_event(changed)?;

    Ok(changed)
  }
}

impl NiriCompositor {
  pub fn new() -> Self {
    Self::default()
  }

  fn get_or_connect_cmd_socket(&mut self) -> miette::Result<&mut niri_ipc::socket::Socket> {
    if self.cmd_socket.is_none() {
      let socket_path = std::env::var_os("NIRI_SOCKET")
        .or_else(|| std::env::var_os("NIRI_SOCKET_PATH"))
        .ok_or_else(|| {
          miette::miette!("NIRI_SOCKET or NIRI_SOCKET_PATH environment variable not set")
        })?;

      self.cmd_socket = Some(niri_ipc::socket::Socket::connect_to(socket_path).into_diagnostic()?);
    }

    Ok(self.cmd_socket.as_mut().unwrap())
  }

  fn apply_compositor_event(&mut self, changed: CompositorEvent) -> Result<Void> {
    let workspaces_changed = changed.contains(CompositorEvent::WORKSPACES);
    let monitors_changed = changed.contains(CompositorEvent::MONITORS);

    if workspaces_changed {
      self.apply_workspaces();
    }

    let mut geometry_refreshed = false;
    if monitors_changed || self.geometry_is_stale() {
      geometry_refreshed = self.refresh_geometry();
    }

    if workspaces_changed || monitors_changed || geometry_refreshed {
      self.apply_monitors();
    }

    if changed.contains(CompositorEvent::WINDOWS) {
      self.apply_windows();
    } else if changed.contains(CompositorEvent::FOCUS) {
      self.apply_focus();
    }

    if changed.contains(CompositorEvent::OVERVIEW) {
      self.state.overview_active = self._state.overview.is_open;
    }

    Ok(Void)
  }

  #[inline]
  fn apply_compositor_state(&mut self) -> Result<Void> {
    self.apply_compositor_event(CompositorEvent::ALL)
  }

  fn apply_windows(&mut self) {
    self.state.active_windows = self
      ._state
      .windows
      .windows
      .values()
      .filter_map(|win| {
        Some(Window {
          id: win.id,
          title: win.title.clone()?,
          class: win.app_id.clone()?,
          is_active: win.is_focused,
          metadata: window_metadata(win.pid, win.layout.window_size),
        })
      })
      .collect();

    self.state.active_windows.sort_unstable_by_key(|w| w.id);
    self.apply_focus();
  }

  fn apply_focus(&mut self) {
    let focused = self
      ._state
      .windows
      .windows
      .values()
      .find(|w| w.is_focused)
      .map(|w| Window {
        id: w.id,
        title: w.title.clone().unwrap_or_default(),
        class: w.app_id.clone().unwrap_or_default(),
        is_active: true,
        metadata: window_metadata(w.pid, w.layout.window_size),
      });

    let focused_id = focused.as_ref().map(|window| window.id);
    for window in &mut self.state.active_windows {
      window.is_active = Some(window.id) == focused_id;
    }

    self.state.active_window = focused;
  }

  fn apply_workspaces(&mut self) {
    self.state.workspaces = self
      ._state
      .workspaces
      .workspaces
      .values()
      .map(|ws| Workspace {
        id: ws.id,
        idx: ws.idx,
        is_active: ws.is_active,
        is_focused: ws.is_focused,
        is_urgent: ws.is_urgent,
        name: ws.name.clone(),
        output: ws.output.clone(),
      })
      .collect();

    self
      .state
      .workspaces
      .sort_unstable_by(|a, b| a.output.cmp(&b.output).then_with(|| a.idx.cmp(&b.idx)));
  }

  fn apply_monitors(&mut self) {
    self.state.monitors = self
      ._state
      .workspaces
      .workspaces
      .values()
      .filter_map(|ws| {
        if let Some(name) = &ws.output
          && ws.is_active
        {
          let (width, height, scale) = self.geometry.get(name).copied().unwrap_or((0, 0, 1.0));
          Some((
            Ustr::from(name),
            Monitor {
              active_workspace: ws.id as u32,
              name: name.into(),
              width,
              height,
              scale,
            },
          ))
        } else {
          None
        }
      })
      .collect();
  }

  fn geometry_is_stale(&self) -> bool {
    self
      .geometry_updated_at
      .map_or(true, |updated| updated.elapsed() > GEOMETRY_TTL)
  }

  fn refresh_geometry(&mut self) -> bool {
    if let Some(geometry) = self.query_output_geometry() {
      self.geometry = geometry;
      self.geometry_updated_at = Some(Instant::now());
      true
    } else {
      false
    }
  }

  fn query_output_geometry(&mut self) -> Option<HashMap<String, (u32, u32, f64)>> {
    let mut geometry = HashMap::new();

    let socket = self.get_or_connect_cmd_socket().ok()?;
    let outputs = match socket.send(niri_ipc::Request::Outputs) {
      Ok(Ok(niri_ipc::Response::Outputs(outputs))) => outputs,
      Ok(_) => return None,
      Err(_) => {
        self.cmd_socket = None;
        return None;
      }
    };

    for (name, output) in outputs {
      if let Some(logical) = output.logical {
        geometry.insert(name, (logical.width, logical.height, logical.scale));
      }
    }

    Some(geometry)
  }
}

fn window_metadata(pid: Option<i32>, size: (i32, i32)) -> HashMap<String, String> {
  let mut metadata = HashMap::new();

  if let Some(pid) = pid {
    metadata.insert(Window::META_PID.to_string(), pid.to_string());
  }

  if size.0 > 0 && size.1 > 0 {
    metadata.insert(Window::META_WIDTH.to_string(), size.0.to_string());
    metadata.insert(Window::META_HEIGHT.to_string(), size.1.to_string());
  }

  metadata
}

fn accepts(state: &EventStreamState, event: &niri_ipc::Event) -> bool {
  match event {
    niri_ipc::Event::WorkspaceActivated { id, .. }
    | niri_ipc::Event::WorkspaceActiveWindowChanged {
      workspace_id: id, ..
    } => state.workspaces.workspaces.contains_key(id),
    _ => true,
  }
}

fn event_mask(event: &niri_ipc::Event) -> CompositorEvent {
  use niri_ipc::Event;

  match event {
    Event::WorkspacesChanged { .. } => CompositorEvent::WORKSPACES | CompositorEvent::MONITORS,
    Event::WorkspaceUrgencyChanged { .. } | Event::WorkspaceActivated { .. } => {
      CompositorEvent::WORKSPACES
    }
    Event::WorkspaceActiveWindowChanged { .. } => CompositorEvent::NONE,
    Event::WindowsChanged { .. }
    | Event::WindowOpenedOrChanged { .. }
    | Event::WindowClosed { .. }
    | Event::WindowFocusChanged { .. } => CompositorEvent::WINDOWS | CompositorEvent::FOCUS,
    Event::OverviewOpenedOrClosed { .. } => CompositorEvent::OVERVIEW,
    Event::WindowLayoutsChanged { .. } => CompositorEvent::WINDOWS | CompositorEvent::FOCUS,
    _ => CompositorEvent::NONE,
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use niri_ipc::Event;

  #[test]
  fn event_masks_only_touch_affected_areas() {
    assert_eq!(
      event_mask(&Event::WorkspacesChanged {
        workspaces: Vec::new()
      }),
      CompositorEvent::WORKSPACES | CompositorEvent::MONITORS
    );
    assert_eq!(
      event_mask(&Event::WorkspaceActivated {
        id: 1,
        focused: true
      }),
      CompositorEvent::WORKSPACES
    );
    assert_eq!(
      event_mask(&Event::WorkspaceActiveWindowChanged {
        workspace_id: 1,
        active_window_id: Some(2)
      }),
      CompositorEvent::NONE
    );
    assert_eq!(
      event_mask(&Event::WindowsChanged {
        windows: Vec::new()
      }),
      CompositorEvent::WINDOWS | CompositorEvent::FOCUS
    );
    assert_eq!(
      event_mask(&Event::WindowFocusChanged { id: Some(1) }),
      CompositorEvent::WINDOWS | CompositorEvent::FOCUS
    );
    assert_eq!(
      event_mask(&Event::WindowClosed { id: 1 }),
      CompositorEvent::WINDOWS | CompositorEvent::FOCUS
    );
    assert_eq!(
      event_mask(&Event::OverviewOpenedOrClosed { is_open: true }),
      CompositorEvent::OVERVIEW
    );
    assert_eq!(
      event_mask(&Event::KeyboardLayoutSwitched { idx: 1 }),
      CompositorEvent::NONE
    );
    assert_eq!(
      event_mask(&Event::ConfigLoaded { failed: false }),
      CompositorEvent::NONE
    );
  }

  #[test]
  fn take_line_preserves_partial_bytes_between_reads() {
    let mut buf = b"{\"Ok\":\"Handled\"}\n{\"Workspaces".to_vec();
    assert_eq!(take_line(&mut buf).as_deref(), Some("{\"Ok\":\"Handled\"}"));
    assert!(take_line(&mut buf).is_none());

    buf.extend_from_slice(b"Changed\":{}}\r\nnext");
    assert_eq!(
      take_line(&mut buf).as_deref(),
      Some("{\"WorkspacesChanged\":{}}")
    );
    assert_eq!(buf, b"next");
  }
}
