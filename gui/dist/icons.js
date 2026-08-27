// Inline SVG icon set.
//
// Everything is drawn here rather than pulled from a font or CDN: the artifact
// CSP blocks external hosts, and inline paths keep the whole UI in one file set
// with no network dependency at all.

const ICONS = {
  // --- brand / nav
  wave: '<path d="M1 12h2l1.5-4 2 8 2-11 2.5 14 2-7"/><path d="M13 12c3 0 3.5-6 7-6h1M13 12c3 0 4-2 7-2h1M13 12c3 0 4 2 7 2h1M13 12c3 0 3.5 6 7 6h1"/><circle cx="22" cy="6" r="1" fill="currentColor" stroke="none"/><circle cx="22" cy="10" r="1" fill="currentColor" stroke="none"/><circle cx="22" cy="14" r="1" fill="currentColor" stroke="none"/><circle cx="22" cy="18" r="1" fill="currentColor" stroke="none"/>',
  home: '<path d="M3 10.5 12 3l9 7.5"/><path d="M5 9.5V20a1 1 0 0 0 1 1h4v-6h4v6h4a1 1 0 0 0 1-1V9.5"/>',
  speaker:
    '<path d="M11 4 6 8H3v8h3l5 4z"/><path d="M15.5 8.5a5 5 0 0 1 0 7"/><path d="M18.5 5.5a9 9 0 0 1 0 13"/>',
  speakerOff:
    '<path d="M11 4 6 8H3v8h3l5 4z"/><path d="m16 9 5 6M21 9l-5 6"/>',
  sliders:
    '<path d="M5 21V14M5 10V3M12 21V12M12 8V3M19 21V16M19 12V3"/><path d="M2 14h6M9 8h6M16 16h6"/>',
  gear: '<circle cx="12" cy="12" r="3.2"/><path d="M19.4 15a1.6 1.6 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.6 1.6 0 0 0-1.8-.3 1.6 1.6 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.6 1.6 0 0 0-1-1.5 1.6 1.6 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.6 1.6 0 0 0 .3-1.8 1.6 1.6 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.6 1.6 0 0 0 1.5-1 1.6 1.6 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.6 1.6 0 0 0 1.8.3H9a1.6 1.6 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.6 1.6 0 0 0 1 1.5 1.6 1.6 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.6 1.6 0 0 0-.3 1.8V9a1.6 1.6 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.6 1.6 0 0 0-1.5 1z"/>',
  keyboard:
    '<rect x="2" y="6" width="20" height="12" rx="2"/><path d="M6 10h.01M10 10h.01M14 10h.01M18 10h.01M6 14h.01M18 14h.01M9 14h6"/>',
  macro:
    '<circle cx="12" cy="12" r="9"/><path d="M8.5 15V9l3.5 4 3.5-4v6"/>',
  layers:
    '<path d="m12 2 9 5-9 5-9-5 9-5z"/><path d="m3 12 9 5 9-5"/><path d="m3 17 9 5 9-5"/>',
  taphold:
    '<path d="M6 20V10M11 20V4M16 20v-7M21 20v-4"/>',
  profiles:
    '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 9h18"/><path d="M8 4v5"/>',
  log: '<path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><path d="M14 2v6h6"/><path d="M8 13h8M8 17h5"/>',
  info: '<circle cx="12" cy="12" r="9"/><path d="M12 11v5"/><path d="M12 8h.01"/>',
  power: '<path d="M12 3v9"/><path d="M18.4 6.6a9 9 0 1 1-12.8 0"/>',

  // --- window controls
  sun: '<circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4"/>',
  copy: '<rect x="9" y="9" width="11" height="11" rx="2"/><path d="M5 15V5a2 2 0 0 1 2-2h8"/>',
  apps: '<rect x="3.5" y="3.5" width="7" height="7" rx="1.5"/><rect x="13.5" y="3.5" width="7" height="7" rx="1.5"/><rect x="3.5" y="13.5" width="7" height="7" rx="1.5"/><rect x="13.5" y="13.5" width="7" height="7" rx="1.5"/>',
  minimize: '<path d="M5 12h14"/>',
  maximize: '<rect x="5" y="5" width="14" height="14" rx="1.5"/>',
  close: '<path d="M6 6l12 12M18 6L6 18"/>',

  // --- status / misc
  gamepad:
    '<path d="M6 12h4M8 10v4"/><circle cx="15.5" cy="11" r="1"/><circle cx="17.5" cy="14" r="1"/><rect x="2" y="6" width="20" height="12" rx="5"/>',
  briefcase:
    '<rect x="2" y="7" width="20" height="13" rx="2"/><path d="M8 7V5a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"/>',
  video: '<rect x="2" y="6" width="14" height="12" rx="2"/><path d="m16 11 6-3v8l-6-3z"/>',
  film: '<rect x="2" y="4" width="20" height="16" rx="2"/><path d="M7 4v16M17 4v16M2 9h5M17 9h5M2 15h5M17 15h5"/>',
  headphones:
    '<path d="M4 15v-3a8 8 0 0 1 16 0v3"/><path d="M4 15a2 2 0 0 1 2-2h1v6H6a2 2 0 0 1-2-2z"/><path d="M20 15a2 2 0 0 0-2-2h-1v6h1a2 2 0 0 0 2-2z"/>',
  monitor:
    '<rect x="2" y="4" width="20" height="13" rx="2"/><path d="M9 21h6M12 17v4"/>',
  chip: '<rect x="7" y="7" width="10" height="10" rx="1.5"/><path d="M10 2v3M14 2v3M10 19v3M14 19v3M2 10h3M2 14h3M19 10h3M19 14h3"/>',
  activity: '<path d="M3 12h4l3 8 4-16 3 8h4"/>',
  cpu: '<rect x="6" y="6" width="12" height="12" rx="2"/><path d="M9 2v4M15 2v4M9 18v4M15 18v4M2 9h4M2 15h4M18 9h4M18 15h4"/>',
  gauge: '<path d="M12 14 8 9"/><path d="M3.5 18a9 9 0 1 1 17 0"/>',
  drop: '<path d="M12 3s6 6.5 6 10.5a6 6 0 0 1-12 0C6 9.5 12 3 12 3z"/>',
  resample: '<path d="M3 8h4l3 8 3-12 3 8h5"/>',
  health: '<path d="M4 20V10M10 20V4M16 20v-8M22 20v-4"/>',
  clock: '<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/>',
  memory:
    '<rect x="3" y="8" width="18" height="10" rx="2"/><path d="M7 8V6M12 8V6M17 8V6M7 12v2M12 12v2M17 12v2"/>',
  windows: '<path d="M3 5.5 10 4.5v7H3z"/><path d="M11.5 4.3 21 3v8.5h-9.5z"/><path d="M3 12.5h7v7L3 18.5z"/><path d="M11.5 12.5H21V21l-9.5-1.3z"/>',
  plus: '<path d="M12 5v14M5 12h14"/>',
  import: '<path d="M12 3v11"/><path d="m8 10 4 4 4-4"/><path d="M4 17v2a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-2"/>',
  arrowRight: '<path d="M5 12h14"/><path d="m13 6 6 6-6 6"/>',
  more: '<circle cx="12" cy="6" r="1.2"/><circle cx="12" cy="12" r="1.2"/><circle cx="12" cy="18" r="1.2"/>',
  restart: '<path d="M3 12a9 9 0 1 0 3-6.7"/><path d="M3 4v5h5"/>',
  pause: '<path d="M9 5v14M15 5v14"/>',
  stop: '<circle cx="12" cy="12" r="9"/><rect x="9" y="9" width="6" height="6" rx="1"/>',
  cloud: '<path d="M17.5 19a4.5 4.5 0 0 0 .5-9 6 6 0 0 0-11.6 1.6A3.7 3.7 0 0 0 7 19z"/><path d="M12 12v5"/><path d="m9.5 14.5 2.5-2.5 2.5 2.5"/>',
  tray: '<path d="M3 13h5l1.5 3h5L16 13h5"/><path d="M5 5h14l2 8v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4z"/>',
  refresh: '<path d="M21 12a9 9 0 1 1-3-6.7"/><path d="M21 4v5h-5"/>',
  discord:
    '<path d="M8.5 9.5c-.8 0-1.4.8-1.4 1.7s.6 1.7 1.4 1.7 1.4-.8 1.4-1.7-.6-1.7-1.4-1.7z"/><path d="M15.5 9.5c-.8 0-1.4.8-1.4 1.7s.6 1.7 1.4 1.7 1.4-.8 1.4-1.7-.6-1.7-1.4-1.7z"/><path d="M8 5.5 6 6c-1.5 2.5-2.2 5.3-2 8.5 1.6 1.2 3.2 1.9 4.7 2.3l1-1.6"/><path d="m16 5.5 2 .5c1.5 2.5 2.2 5.3 2 8.5-1.6 1.2-3.2 1.9-4.7 2.3l-1-1.6"/>',
  github:
    '<path d="M9 19c-4 1.3-4-2.2-6-2.7m12 5.2v-3.4c0-1 .1-1.4-.5-2 2.8-.3 5.5-1.4 5.5-6a4.6 4.6 0 0 0-1.3-3.2 4.3 4.3 0 0 0-.1-3.2s-1-.3-3.4 1.3a11.7 11.7 0 0 0-6.2 0C6.6 3.4 5.6 3.7 5.6 3.7a4.3 4.3 0 0 0-.1 3.2A4.6 4.6 0 0 0 4.2 10c0 4.6 2.7 5.7 5.5 6-.6.6-.6 1.2-.5 2V21"/>',
  key: '<circle cx="8" cy="15" r="4"/><path d="m10.8 12.2 8.2-8.2"/><path d="m17 6 2 2"/><path d="m14 9 2 2"/>',
  globe:
    '<circle cx="12" cy="12" r="9"/><path d="M3 12h18"/><path d="M12 3c2.6 2.3 4.1 5.5 4.1 9s-1.5 6.7-4.1 9c-2.6-2.3-4.1-5.5-4.1-9s1.5-6.7 4.1-9z"/>',
  wrench:
    '<path d="M14.7 6.3a4 4 0 0 0 5 5l-9.4 9.4a2.1 2.1 0 0 1-3-3z"/><path d="m14.7 6.3 3-3"/>',
  chevron: '<path d="m6 9 6 6 6-6"/>',
  caretLeft: '<path d="m14 6-6 6 6 6"/>',
  caretRight: '<path d="m10 6 6 6-6 6"/>',
  caretUp: '<path d="m6 14 6-6 6 6"/>',
  caretDown: '<path d="m6 10 6 6 6-6"/>',
  check: '<path d="m5 12 5 5 9-10"/>',
  switchIcon: '<path d="M3 8h13l-3-3"/><path d="M21 16H8l3 3"/>',

  // --- setup / uninstall
  install:
    '<path d="M12 3v10"/><path d="m8 9 4 4 4-4"/><rect x="3" y="15" width="18" height="6" rx="2"/><path d="M7 18h.01"/>',
  trash:
    '<path d="M4 7h16"/><path d="M9 7V5a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v2"/><path d="M6 7v12a2 2 0 0 0 2 2h8a2 2 0 0 0 2-2V7"/><path d="M10 11v6M14 11v6"/>',
  folder:
    '<path d="M3 7a2 2 0 0 1 2-2h4l2 2.5h8a2 2 0 0 1 2 2V18a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>',
  arrowLeft: '<path d="M19 12H5"/><path d="m11 6-6 6 6 6"/>',
  circle: '<circle cx="12" cy="12" r="8"/>',
  alert: '<path d="M12 4 2.5 20h19z"/><path d="M12 10v4"/><path d="M12 17h.01"/>',
  pointer: '<path d="M4 3l6.5 16 2.3-6.8 6.8-2.3z"/>',
};

/// Replace every `data-icon` placeholder with its SVG. Called again after any
/// render, since new nodes arrive with placeholders of their own.
function paintIcons(root = document) {
  for (const node of root.querySelectorAll("[data-icon]")) {
    const name = node.dataset.icon;
    const body = ICONS[name];
    if (!body) continue;
    const size = node.dataset.size || 17;
    node.innerHTML =
      `<svg width="${size}" height="${size}" viewBox="0 0 24 24" fill="none" ` +
      `stroke="currentColor" stroke-width="1.7" stroke-linecap="round" ` +
      `stroke-linejoin="round">${body}</svg>`;
    // Painted once; clearing the marker keeps re-renders cheap.
    delete node.dataset.icon;
  }
}

/// Build an icon span for code that constructs DOM directly.
function icon(name, size = 17, className = "") {
  const s = document.createElement("span");
  if (className) s.className = className;
  s.dataset.icon = name;
  s.dataset.size = String(size);
  return s;
}
