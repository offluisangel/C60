---
name: C60
description: A compact desktop player with a near-black warm canvas and one Flame Pea accent.
colors:
  accent: "#e15d33"
  canvas: "#140c09"
  surface: "#372621"
  active-row: "#2b1813"
  selection: "#5c220f"
  tab-hover: "#49352d"
  control: "#533930"
  control-hover: "#624538"
  active-control-hover: "#4d2c20"
  text-primary: "#fdedeb"
  text-muted: "#d1aaa0"
  glass-text-muted: "#f5dfda"
  ink: "#240803"
typography:
  display:
    fontFamily: "Ubuntu Bold"
rounded:
  control: "5px"
  tab-group: "7px"
  primary-transport: "9px"
components:
  play-pause:
    backgroundColor: "{colors.accent}"
    textColor: "{colors.ink}"
    rounded: "{rounded.primary-transport}"
  secondary-button:
    backgroundColor: "{colors.control}"
    textColor: "{colors.text-primary}"
    rounded: "{rounded.control}"
  tab-selected:
    backgroundColor: "{colors.selection}"
    textColor: "{colors.text-primary}"
    rounded: "{rounded.control}"
---

# Design System: C60

## Overview

**Creative North Star: "A turntable in low light"**

Keep the interface dark, warm, and compact. Let the play button, the current track, and clear interaction states stand out rather than coloring every surface orange.

## Colors

- **Accent:** Flame Pea 400 is the fixed brand orange. Use it for Play/Pause, playback progress, the active track, selected transport modes, the tab marker, and the queue insertion line.
- **Surfaces:** The near-black canvas is the darkest large surface. The tab group and Options menu use a lighter warm surface. The active track and selected tab have their own fills; orange remains a cue, not a panel background.
- **Frosted glass:** When the optional native backdrop is active, draw only the window canvas at 60% opacity (40% transparency). Use the lighter glass secondary text over the translucent canvas; keep controls, focus outlines, and active track cues unchanged. When the native effect is unavailable, use the opaque canvas and standard secondary text.
- **Text and controls:** Use warm cream for primary text and focus outlines, and muted rose for secondary labels. Secondary buttons use the warm control colors; dark ink belongs on the orange primary control.
- **Sources:** Window and tab colors live in [`src/main.rs`](src/main.rs); transport states live in [`src/transport_style.rs`](src/transport_style.rs). This document records the implemented values, not the entire reference ramp as active UI tokens.

## Typography

Use the bundled Ubuntu Bold for the C60 display name. Ordinary interface text uses egui's proportional font; artist and secondary labels sit below track titles in the visual hierarchy.

## Layout

The desktop window is 760 × 520 logical points. Library and Queue share the left pane; artwork and transport stay on the right. Keep the fine divider and compact rows instead of adding nested cards.

## Shapes

Small rounded rectangles frame tabs and buttons. Play/Pause is the larger rounded-square control. Keep the turntable silhouette in the app icon: a cream record, dark grooves and tile, and an orange center label and tonearm. The SVG is the source; its 256 × 256 PNG is bundled for the window icon and missing cover art.

## Components

- **Tabs:** The selected tab uses a warm fill and a short orange marker. Keyboard focus has its own outline; it should not look like selection.
- **Buttons:** Keep Add folder, the Options controls, and secondary transport buttons warm across resting and hover states. Reserve a filled orange face for Play/Pause.
- **Queue:** Retain the dotted handle and independent remove button. The orange insertion line appears only while dragging to a valid position.
