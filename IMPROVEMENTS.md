# Improvements backlog (impact/effort: H/M/L)
| # | Item | Impact/Effort | Owner | Status |
|---|---|---|---|---|
| 1 | Welcome: dialog role, Esc to skip, autofocus | M/S | lead | done |
| 2 | Welcome: virtual-cable (VB-Cable) step pointing to Audio page card | H/S | agent A | done |
| 3 | Surface silent catch blocks in Home/Audio as toasts | H/S | agent A | done |
| 4 | aria-labels on icon-only buttons (Home, Audio, Settings, Profiles, SyncHelper) | M/S | A/C | done |
| 5 | Store: install/update progress + busy-disable + retry | H/M | agent B | done |
| 6 | Store: empty/offline catalog state | M/S | agent B | done |
| 7 | Uninstall confirm wording | L/S | agent B | done |
| 8 | Settings: describe each setting, role=switch/aria-checked on toggles | M/S | agent C | done |
| 9 | Dialog: focus trap, aria-modal, Esc | M/S | agent C | done |
| 10 | Toasts: aria-live region | M/S | agent C | done |
| 11 | Profiles: empty state | L/S | agent C | done |
| 12 | Equalizer: labels on band sliders, keyboard | M/S | agent C | done |
| 13 | mictools: no-mic empty state, polling cost, slider labels | M/M | agent D | done |
| 14 | appvolume: no-apps empty state, slider labels | M/S | agent D | done |
| 15 | rooms: refresh swallows errors (bare catch), sounds() has no catch, input labels, Enter-to-open room, empty-name validation | M/S | lead/next | done |
| 16 | nowplaying: act() swallows errors; progress bar needs role=progressbar; polling pauses when hidden | L/S | next | done |
| 17 | cursors: audit Discover tab states, a11y | M/M | next | done |
| 18 | Mojibake in source strings (e.g. dash/dot shown as garbled chars in some terminals) - verify file encoding is UTF-8 | L/S | next | done |

| 19 | Mic Tools 80ms poll -> push/slower; re-render cost | M/M | - | not done |
| 20 | About link buttons lack catch; Welcome focus trap; reduced-motion | L/S | - | not done |
| 21 | Console-window check: all curl/tar/rundll32 spawns hidden; explorer/mmc spawns intentionally visible | M/S | lead | done |
| 22 | multiout-net cargo check errors (parent investigating) | H/? | parent | not touched |
| 23 | Mojibake in mictools.tsx strings (check encoding) | L/S | - | not verified |


## Second round (all done unless noted)
Home dashboard + health cards; cable status/repair card (classify_health + tests); cancellable add-on downloads with per-add-on progress and failure reason; command palette (Ctrl+K, Alt+1..9); Welcome focus trap + reduced motion; Settings sections/reset/diagnostics; profile rename/duplicate; lazy-loaded pages (main 107->67 kB); contrast fix; Mic Tools adaptive poll; Cursor favourites/filters/safe install; Now Playing seek; add-on onboarding cards; Rust tests across host, sdk, rooms, nowplaying, mictools, cursors, appvolume, engine; fixes: percent_decode panic, rooms 0-Hz WAV hang, update size cap.
Remaining: no live-app testing; Discover tab and Welcome steps 2-3 not screenshotted; Equalizer preset rename; appvolume/mictools audio loops untested.

