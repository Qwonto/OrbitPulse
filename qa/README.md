# Orbit Pulse 0.2.2 / Offline UI verification

Run from the root of the source tree. Requires Python 3.10+ and Playwright with Chromium. The visual suite also uses Pillow and NumPy.

```sh
python3 qa/smoke.py
python3 qa/polish.py
# Or specify an existing Chromium/Chrome executable:
python3 qa/smoke.py --chromium /path/to/chrome
# Optional static check: Windows PE x64 embeds the exact local web assets, not the test fixture:
python3 qa/smoke.py --exe 'Orbit Pulse.exe'
```

All screenshots except **offline** use a synthetic IPC test fixture, NOT measurements from a PC. There is no demo mode or mock in the shipping UI. Tests intercept the local application origin and load only the files in `web/`, with the native Content Security Policy. They reject other requests. The scripts do not run the Rust executable, send probes, hide a real window or read personal hardware data.

## Smoke

- **mock**: desktop, intermediate, 680×560 and the actual minimum 680×480 viewport. Tests selection, drag/reset, keyboard history, temporary markers, absence of the tray button and legacy controls. A host visibility notification must stop WebGL draw calls, even while 60 CPU frames and two five-city results arrive. Restoring the window must restart rendering with the latest readings. The timeline is replayed for all five cities before hiding and at both hidden timestamps. No outgoing hide command is allowed.
- **ipc**: cold start, including a complete result arriving before the first hardware frame. Only the ready handshake may leave JS; there is no manual button. Simulated native updates consist of running and ready events with all five cities, separated by 30 one-second fixture frames per cycle. Selecting Singapore must not prevent any other row, rank or history from updating. Verifies zero or sub-millisecond responses, timeouts, DNS and other unavailable states, missing adapter and GPU, the 900-frame history limit, and recovery. Regression checks inject five legacy TCP 6 ms results, unequal TCP and mixed ICMP/TCP; no TCP values may reach the rows, map, ranks or timeline.
- **fallback**: WebGL disabled; verify an interactive 2D map, its geometry and its redraw behavior on hide/restore.
- **offline**: no native bridge and no synthetic data. Missing measurements remain empty.

Select one group with `--case mock|ipc|fallback|offline`.

`qa/globe.js` samples the drawn Earth layer, not a mock shape or a screenshot of the surrounding instrument face. For each pose, it converts the half-alpha silhouette's area to the radius of an equal-area disk in CSS pixels. It measures the nearest exterior and farthest interior pixel relative to the center, catching local dents as well as elongated shapes. Maximum radial deviation is 1.5 CSS px; radius must not change by more than 1 px across rotations and animation. This hook reads the existing layers immediately after drawing and does not change the renderer's settings.

## Visual and interaction regression

`qa/polish.py` checks keyboard focus, dimensions, text contrast and layout; mobile widths are stress tests beyond the 680×480 minimum test size. At 1360×870 it also samples highlight neutrality and tonal range on the globe. The lens probe places a diagonal test grid BEHIND the actual hardware pane and takes screenshots before and after setting only SVG displacement to zero, leaving opacity, blur and shading unchanged. `probe-warp.png` and `probe-flat.png` are calibration images, not app previews.

Contrast estimates use each visible label's computed colour and a screenshot with text paint removed. A 5th-percentile contrast ratio is tested at printed pixels in each run, not the entire background. Focus styling and geometry are checked separately. These heuristics complement manual review, not a WCAG certification. The minimum target heuristic uses 24px desktop / 44px touch. References: [WCAG 2.2](https://www.w3.org/TR/WCAG22/), [UI UX Pro Max](https://github.com/nextlevelbuilder/ui-ux-pro-max-skill/blob/main/.claude/skills/ui-ux-pro-max/SKILL.md), [Impeccable](https://github.com/pbakaus/impeccable/blob/main/.pi/skills/impeccable/SKILL.md), [Frontend Design](https://github.com/anthropics/skills/blob/main/skills/frontend-design/SKILL.md).

Reports, screenshots and loaded-asset fingerprints are written under `qa/out/`. The 30-second test cycles use synthetic timestamps, not a wall-clock verification of the Rust scheduler. These tests cannot verify native Windows/WebView2, operating-system tray integration, hardware counters or real ICMP. The optional PE check only validates format and embedded assets.
