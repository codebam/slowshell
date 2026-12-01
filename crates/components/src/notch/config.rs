use slowshell_widgets::ComponentOptions;

pub fn parse_notch_elements(options: Option<&ComponentOptions>) -> Vec<String> {
  if let Some(opts) = options {
    if let Some(strings) = opts.strings("notch") {
      if !strings.is_empty() {
        return strings.into_iter().map(String::from).collect();
      }
    }
    if let Some(s) = opts.str("notch") {
      if !s.is_empty() {
        return vec![s.to_string()];
      }
    }
  }
  vec![
    "clock".to_string(),
    "nowplaying".to_string(),
    "tray".to_string(),
    "network".to_string(),
    "battery".to_string(),
    "workspaces".to_string(),
    "window".to_string(),
    "system".to_string(),
  ]
}

pub fn parse_clock_format(options: Option<&ComponentOptions>) -> &str {
  options
    .and_then(|o| o.str("clock-format"))
    .and_then(|fmt| if fmt.is_empty() { None } else { Some(fmt) })
    .unwrap_or("%H:%M")
}

pub fn parse_system_displays(options: Option<&ComponentOptions>) -> Vec<String> {
  let list = if let Some(opts) = options {
    if let Some(strings) = opts.strings("system-display") {
      strings.into_iter().map(String::from).collect()
    } else if let Some(s) = opts.str("system-display") {
      vec![s.to_string()]
    } else {
      vec!["cpu".to_string(), "mem".to_string()]
    }
  } else {
    vec!["cpu".to_string(), "mem".to_string()]
  };

  list
    .into_iter()
    .filter(|item| item == "cpu" || item == "mem")
    .collect()
}

pub fn parse_priority(options: Option<&ComponentOptions>) -> Vec<String> {
  if let Some(opts) = options {
    if let Some(strings) = opts.strings("priority") {
      if !strings.is_empty() {
        return strings.into_iter().map(String::from).collect();
      }
    }
    if let Some(s) = opts.str("priority") {
      if !s.is_empty() {
        return vec![s.to_string()];
      }
    }
  }
  vec!["nowplaying".to_string(), "window".to_string()]
}

pub fn parse_battery_status(options: Option<&ComponentOptions>) -> bool {
  options
    .and_then(|o| {
      o.bool("battery-status").or_else(|| {
        o.str("battery-status")
          .map(|s| s.eq_ignore_ascii_case("true") || s == "1")
      })
    })
    .unwrap_or(false)
}

pub fn parse_sound_status(options: Option<&ComponentOptions>) -> bool {
  options
    .and_then(|o| {
      o.bool("sound-status").or_else(|| {
        o.str("sound-status")
          .map(|s| s.eq_ignore_ascii_case("true") || s == "1")
      })
    })
    .unwrap_or(true)
}

pub fn parse_brightness_status(options: Option<&ComponentOptions>) -> bool {
  options
    .and_then(|o| {
      o.bool("brightness-status").or_else(|| {
        o.str("brightness-status")
          .map(|s| s.eq_ignore_ascii_case("true") || s == "1")
      })
    })
    .unwrap_or(true)
}
