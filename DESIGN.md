---
name: Pakat
description: Native desktop video compression with a dark canvas and rounded tonal controls.
colors:
  canvas: "#0B0C0E"
  card: "#14161A"
  input: "#1F2228"
  hover: "#2A2E36"
  border: "#262A32"
  accent: "#BFE3F7"
  on-accent: "#0B1217"
  text: "#F2F4F7"
  muted: "#8B929E"
  success: "#86DFAC"
  warning: "#F2B872"
  warning-bg: "#3A2A1A"
  danger: "#EB5757"
typography:
  body:
    fontFamily: "Inter"
    fontSize: "13px"
  control:
    fontFamily: "Inter"
    fontSize: "13px"
  supporting:
    fontFamily: "Inter"
    fontSize: "11.5px"
rounded:
  input: "8px"
  tile: "12px"
  card: "16px"
  pill: "99px"
spacing:
  tight: "6px"
  control: "8px"
  gutter: "12px"
components:
  primary-button:
    backgroundColor: "{colors.accent}"
    textColor: "{colors.on-accent}"
    rounded: "10px"
    height: "36px"
  card:
    backgroundColor: "{colors.card}"
    textColor: "{colors.text}"
    rounded: "{rounded.card}"
    padding: "12px"
  queue-tile:
    backgroundColor: "{colors.input}"
    rounded: "{rounded.tile}"
    padding: "8px"
---

# Design System: Pakat

## Overview

Pakat is a native Windows task interface rendered with Rust eframe/egui 0.38.1. The user's visual direction is a near-black canvas, rounded cards and a three-column workspace. The preview leads; queue selection, compression targets and progress stay legible around it.

The palette above defines Dark mode. Existing System, Light and Dark preferences remain available; Light mode uses egui's light surfaces and darker semantic text colors. Preserve the native desktop workflow.

**Key Characteristics:**

- Fixed queue and inspector cards around an aspect-preserving preview.
- Flat tonal surfaces with a pale blue action color.
- Painter-drawn icons, rounded media and a compact transport dock.
- A focused startup file selector over a softly blurred workspace.

## Colors

The dark palette uses neutral charcoal surfaces and pale blue for primary actions and selection badges. src/app.rs defines each named color once.

- Canvas and card separate the workspace from its controls; input and hover distinguish interactive surfaces.
- Text and muted establish hierarchy. Success, warning and danger carry status; warning panels use warning-bg.
- Accent actions use on-accent text. Selected queue tiles use the input surface and a drawn check badge.

**The Contrast Rule.** Pale semantic colors belong to Dark mode. Light mode uses darker success (#196F41), warning (#8B4D0C), error (#B42929) and accent (#1F6084) text. Pale accent fills retain dark text.

## Typography

Inter is embedded through FontDefinitions from assets/fonts/Inter.ttf; its license is assets/fonts/OFL.txt. Default egui fonts remain fallbacks. Source timestamps and generated commands use egui's monospace family.

- Body and buttons: 13 logical pixels.
- Supporting labels: 11.5 logical pixels.
- Timeline ruler: 10 logical pixels.
- Startup title: 24 logical pixels; drop prompt: 22; file action: 15.
- Long filenames and paths truncate with their full contents on hover.

## Layout

The minimum client area is 1024 × 600 logical pixels; the default is 1280 × 800. Native captures and layout tests also cover 1920 × 1080. At higher operating-system scale factors, physical pixel dimensions increase accordingly.

The outer margin is 12 horizontally and 8 vertically. The queue card is 260 wide, the inspector is 300 wide and gutters are 12. The center takes the remaining space. The header and footer are slim; panels are transparent and card boundaries supply separation.

The inspector reserves a 210-point bottom region for the tinted estimate, queue summary and Compress/Cancel actions. Its upper settings region scrolls. The estimate's reserved text viewport is 110 points, with scrolling for exceptional content. The center can scroll when logs, errors or portrait media require more height.

**The Pinned Action Rule.** Scrolling settings must not move the estimate or export actions. Preserve editable Start/End timestamps alongside their playhead-cut pills.

Startup places a full-height, 300-point source panel on the left, with 24-point horizontal and 28-point vertical content insets. The right drop box is centered with 48-point horizontal insets; its height is half the window height, clamped to 260-420 points. The sidebar reserves 224 points at the bottom when an update notice is present, or 100 otherwise, so Cancel and Preferences | About stay visible at the minimum window size. This startup surface temporarily covers the three-column workspace.

## Elevation & Depth

The startup backdrop samples the actual workspace through three half-resolution Kawase passes at strength 0.25 in src/startup_blur.rs. A black tint at alpha 45/255 sits above the blur. The left panel uses opaque card fill; the right drop box uses card-colored fill at alpha 120/255, increasing to 180/255 while files hover. Startup text and controls render after the blur and remain sharp.

Workspace cards use tonal layering and a single one-point border. No workspace card shadows are added. Native popup and window affordances retain egui behavior.

## Shapes

The shared card_frame helper supplies a 16-point radius, one-point border and 12-point inner margin. Queue tiles use 12-point corners and 8-point padding. Thumbnails and ordinary fields use 8-point corners; the main preview uses 16. Small filename and transport pills use fully rounded ends.

Preview images fit source proportions. FFmpeg's existing letterboxing is removed through texture UVs so the image boundary follows the source frame without discarding source content.

## Components

- **Header:** a drawn app mark, truncated filename pill, encoder status, log-drawer toggle and Settings gear. Tool diagnostics and retry paths remain reachable.
- **Queue:** Add Videos pill, ghost Clear control, tonal tiles, rounded thumbnails and drawn check badge for selection. Reorder/remove controls keep hover text and disabled states.
- **Inspector:** collapsible File details, existing dropdowns, Size/Percentage segmented selection and shared output controls. The tinted estimate is distinct from scrolling settings.
- **Primary action:** pale blue fill, dark text, 36-point height and 10-point corners. Cancel is secondary and enables during active work.
- **Transport:** drawn Reset, source-frame step, circular Play/Pause and Mute icons. Icon buttons reveal a frame on hover; focus is outlined and disabled icons dim. Start/End pills cut at the playhead; timestamp inputs remain editable.
- **Timeline:** time ruler, tonal clip bar, external pill handles and a line playhead with a dot. Drag handles cannot cross; minimum kept duration is one millisecond.
- **Footer:** slim queue progress, percentage, remaining/elapsed times and When done. The track stays visible at zero progress.
- **Startup source selector:** render_source_selection in src/app.rs supplies the dark left panel, an 80-point file action with 12-point corners and a Painter-drawn video-file icon. Open file supports one or more videos through the native picker; folder picking and title selection are absent. Adding files dismisses the selector. Cancel or Escape opens the empty workspace; Escape leaves the selector open while Options is open. Preferences opens General and About opens About in the foreground Options window. The underlying workspace stays disabled while the selector is open.
- **Startup drop box:** a 16-point rounded frame with a one-point muted border, centered file icon and drop prompt. File hover changes the border to a two-point accent stroke, increases the fill opacity and changes the prompt to "Release to add your videos". A cached newer release adds a 12-point rounded notice with 14-point padding above Cancel; View update opens Options > Updates. Update checks remain manual.

## Do's and Don'ts

### Do:

- **Do** style through Margin, style.spacing, Visuals and shared native helpers.
- **Do** preserve the three-column workspace and 12-point gutters.
- **Do** draw icons with egui::Painter, supply hover descriptions and preserve keyboard focus and disabled states.
- **Do** fit portrait, square and landscape previews without stretching.

### Don't:

- **Don't** use HTML/CSS for this application or import old egui panel examples without checking 0.38.1.
- **Don't** use glyphs or emoji as interface icons.
- **Don't** replace the queue's selection badge with an accent outline.
- **Don't** add a thumbnail filmstrip, search or new preset feature as part of this redesign.
