use std::os::fd::{AsRawFd, OwnedFd};

pub fn notify_signal(fd: &OwnedFd) {
  let buf = 1u64.to_ne_bytes();
  unsafe {
    libc::write(fd.as_raw_fd(), buf.as_ptr() as *const libc::c_void, 8);
  }
}

// drainage
pub fn drain_signal_fd(fd: i32) {
  slowshell_core::listeners::drain_fd(fd);
}
