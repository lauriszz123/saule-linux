# UI/UX Conformance Spec & Audit Protocol

**Reference document for automated UI review. Paste this whole file as context, then point the agent at the codebase.**

Version 1.0 — baseline: Apple HIG conventions for macOS 27 / iPadOS 27 / iOS 27 (Liquid Glass era), adapted for a custom glass-and-motion design system.

---

## 0. AGENT INSTRUCTIONS — READ FIRST

You are performing a **UI/UX conformance audit and repair pass** on this codebase, using this document as the single reference.

### 0.1 Your mandate

1. **Inventory** every piece of UI: screens, views, panels, components, controls, dialogs, menus, bars, overlays, states.
2. **Check** each one against every applicable rule in §2–§18.
3. **Fix** mismatches in code, in the smallest edit that brings the element into conformance.
4. **Report** everything you changed and everything you flagged but did not change, using the template in §20.

### 0.2 Non-negotiable behaviour

- **Never remove, flatten, disable, or "simplify" the frosted-glass material or any existing animation.** See §1. These are the design system, not deviations from it. If a rule in this document appears to conflict with the glass or the motion, the glass and the motion win, and you log the conflict instead of resolving it yourself.
- **Never do a visual redesign.** You are correcting inconsistency, not changing art direction.
- **Prefer tokens over literals.** If you find a hard-coded value that has a token, replace it with the token. If a token does not exist and the value recurs 3+ times, create the token and say so in the report.
- **One concern per change.** Do not bundle refactors, dependency bumps, or performance rewrites into a conformance fix.
- **Read before you write.** Derive the real token values, material definitions, and animation curves from the codebase itself (§0.4) before applying any number from §2. The numbers in §2 are defaults for gaps, not overrides for decisions already made.
- **If a fix is ambiguous or destructive, do not guess.** Flag it as `NEEDS-DECISION` with the options.

### 0.3 Order of authority

When two sources disagree, follow this order:

1. **Existing glass material + existing motion** (§1 invariants)
2. **The project's own design tokens / theme files**, if they exist
3. **Accessibility requirements** (§13)
4. **This document's platform rules** (§3–§12, §14–§18)
5. **Your own aesthetic preference** — never a source of authority

### 0.4 Required first step: build the system map

Before changing a single line, produce a `UI-SYSTEM-MAP.md` (or append to the report) containing:

| What to find | How to record it |
|---|---|
| Token sources | File paths for spacing, radius, color, type, motion |
| Glass material definition | Every place blur/backdrop/opacity/noise/border is defined |
| Motion library | Every easing curve, duration constant, transition helper, keyframe set |
| Component inventory | Component name → file → where it is used |
| Screen inventory | Screen/route/window name → file |
| Theme variants | light / dark / high-contrast / reduced-transparency / reduced-motion paths |
| Form factors | Which breakpoints or targets exist (desktop / tablet / phone / compact window) |

Everything after this works off that map. If the map shows the project already defines a value, **that value becomes the spec** and this document's default is discarded for that property.

### 0.5 Severity levels

Use these in the report:

- **P0 — Broken**: unusable, inaccessible, or visually broken. Fix immediately.
- **P1 — Inconsistent**: works, but breaks a system rule (wrong spacing scale, missing state, mismatched radius). Fix.
- **P2 — Missing polish**: a required animation, hover state, or empty state does not exist. Add it.
- **P3 — Flag only**: needs a human decision, or is a deliberate-looking exception. Do not change.

---

## 1. INVARIANTS — DO NOT CHANGE

These are the identity of the system. Treat them as read-only unless the rule explicitly says "extend".

### 1.1 Frosted glass is protected

**MUST NOT:**
- Remove, reduce, or replace backdrop blur / frosted material on any surface that currently has it
- Replace a glass surface with a solid fill "for contrast" or "for performance"
- Change blur radius, saturation, noise/grain, tint, border highlight, or inner shadow values of the existing material
- Add a second, different glass recipe alongside the existing one
- Introduce opaque overlays, scrims, or backgrounds that defeat the glass behind them

**MUST:**
- Reuse the **existing** material definition by reference whenever a new surface needs glass
- Keep the material's full stack intact: blur + tint + saturation + border/highlight + shadow are one unit, not four independent knobs
- Keep the glass on the **chrome layer only** (bars, sidebars, panels, menus, popovers, overlays, controls) and never on the content layer behind it — see §3.2

**MAY (and should, if missing):**
- Add the project's existing glass material to a chrome surface that is currently a flat fill and inconsistent with its siblings — this is a §3 conformance fix, and it is additive
- Add the **fallback** path required by §17.3 for reduced-transparency, which is a parallel branch and must not alter the default branch

### 1.2 Animations are protected

**MUST NOT:**
- Delete, shorten, lengthen, or re-curve an existing animation or transition
- Replace a custom easing with a generic `ease` / `linear` / library default
- Remove stagger, spring physics, parallax, morph, or scroll-linked behaviour
- Turn a continuous/interruptible animation into a discrete state flip
- Add `prefers-reduced-motion` handling by **deleting** the animation — it must branch, not disappear (§17.4)

**MUST:**
- Reuse the **existing** duration constants and easing curves for any animation you add
- Keep animations interruptible and reversible where they already are

**MAY (and should, if missing):**
- **Add** missing animations so that motion coverage is complete and consistent — this is an explicit part of the mandate. See §12.6 for the required inventory. A control that snaps while its three siblings animate is a P2 defect.

### 1.3 How to handle an apparent conflict

If a rule here seems to require weakening the glass or the motion:

1. Do not weaken it.
2. Look for the orthogonal fix. Low contrast on glass is almost always fixable with text weight, a content-aware legibility layer behind the text only (§3.4), or a larger type size — not by removing blur.
3. If no orthogonal fix exists, log `P3 / NEEDS-DECISION` with: the rule, the invariant, and 2–3 options.

---

## 2. DESIGN TOKENS

If the project defines these, the project wins (§0.3). Use the following only to fill gaps, and to judge whether existing values are *internally consistent*.

### 2.1 Spacing

Base grid: **4 pt**, preferred steps on **8 pt**.

| Token | Value | Use |
|---|---|---|
| `space-0.5` | 2 | hairline nudges, icon optical alignment |
| `space-1` | 4 | icon↔label, inside dense chips |
| `space-2` | 8 | related elements inside a group |
| `space-3` | 12 | control internal padding, list row vertical |
| `space-4` | 16 | default edge margin (compact), between groups |
| `space-5` | 20 | edge margin (regular width) |
| `space-6` | 24 | section separation |
| `space-8` | 32 | major block separation |
| `space-10` | 40 | screen-level breathing room |
| `space-12` | 48+ | hero / empty-state padding |

**Rules**
- Every gap, padding, and margin MUST resolve to a token. Arbitrary values (`13px`, `17px`, `0.9rem`) are P1.
- Spacing MUST be set by the parent (gap/stack spacing), not by margins on children, so components stay reusable. Stray child margins are P1.
- Optical exceptions (icon centering, glyph overhang) are allowed but MUST be commented as optical.

### 2.2 Corner radius & concentricity

| Token | Value | Use |
|---|---|---|
| `radius-xs` | 6 | tags, badges, inline fields |
| `radius-sm` | 8 | small buttons, pills in dense bars |
| `radius-md` | 12 | standard controls, list rows, cards |
| `radius-lg` | 16 | grouped list sections, inner panels |
| `radius-xl` | 22 | sheets, popovers, floating bars |
| `radius-2xl` | 28 | windows, full-screen panels |
| `radius-full` | 9999 | circular controls, avatars, toggles |

**The concentricity rule (high-priority check):**

```
inner_radius = outer_radius − padding_between_them
```

A 12 pt-padded child inside a `radius-xl` (22) container gets a radius of **10**, not 22 and not 12. Nested radii that do not satisfy this are **P1** and produce the "wobbly corner" look that reads as unpolished.

**Rules**
- Concentric nesting MUST be checked at every level: window → panel → card → control.
- Continuous/squircle curvature MUST be used consistently — if the system uses a superellipse for windows, do not mix in circular-arc radii on children sharing an edge.
- Corner radius MUST NOT exceed half the smaller dimension of the element.
- A floating bar or panel inset from a screen/window edge MUST have its radius relate to the enclosing radius, not be chosen freely.

### 2.3 Type scale

Default scale (desktop-first; scale up ~1–2 steps for touch-primary form factors):

| Role | Size / Line height | Weight | Use |
|---|---|---|---|
| `display` | 34 / 41 | 700 | first-run, hero, lock-style surfaces |
| `title-1` | 28 / 34 | 700 | screen titles (large-title style) |
| `title-2` | 22 / 28 | 600 | section titles, dialog titles |
| `title-3` | 20 / 25 | 600 | card titles, grouped headers |
| `headline` | 17 / 22 | 600 | emphasized row primary text |
| `body` | 17 / 22 (touch) · 13 / 17 (pointer) | 400 | default reading text |
| `callout` | 16 / 21 | 400 | supporting text |
| `subheadline` | 15 / 20 | 400 | row secondary text |
| `footnote` | 13 / 18 | 400 | metadata, timestamps |
| `caption-1` | 12 / 16 | 400 | labels under icons |
| `caption-2` | 11 / 13 | 500 | dense chrome, status bars |

**Rules**
- Every text element MUST use a named role. Free-floating font sizes are P1.
- MUST NOT skip more than two steps between a title and its body, and MUST NOT use two adjacent steps for different roles in the same block — hierarchy comes from the scale, not from arbitrary pairs.
- Type MUST scale with the system text-size setting. Fixed pixel type that ignores user text scaling is **P0 accessibility**.
- Layout MUST survive text at **200%** without clipping, truncating meaning, or overlapping. Test at the largest step.
- Line length for reading content SHOULD be capped at **~60–75 characters**; wide panels get a readable-width container, not full-bleed paragraphs.
- Section headers in lists/forms use **Title Case**, not ALL CAPS. All-caps headers are a legacy look and are P1 if mixed with title-case ones.
- Numerals in tables, timers, and anything that updates MUST be tabular/monospaced-figure so they do not jitter. Jittering digits are P1.
- Truncate with a middle or tail ellipsis, never clip mid-glyph. Any truncated string MUST have the full value available via tooltip/accessible name.

### 2.4 Color & contrast

**Semantic tokens are mandatory.** Raw hex in component code is P1.

Required semantic set (name them however the project already does):

- `text-primary`, `text-secondary`, `text-tertiary`, `text-disabled`, `text-on-accent`
- `fill-primary`, `fill-secondary`, `fill-tertiary` (for non-glass solid surfaces)
- `separator`, `separator-opaque`
- `accent` (+ `accent-hover`, `accent-pressed`, `accent-disabled`)
- `success`, `warning`, `danger`, `info` — each with a text-safe and a fill variant
- `focus-ring`

**Contrast (measured against the *effective* backdrop behind glass, in the worst realistic case):**

| Content | Minimum |
|---|---|
| Body text | **4.5:1** |
| Large text (≥22 pt, or ≥18 pt bold) | **3:1** |
| Icons and essential graphics | **3:1** |
| Control boundaries that carry meaning | **3:1** |
| Focus indicator vs adjacent colors | **3:1** |

**Rules**
- Contrast on glass MUST be verified against both a light and a dark backdrop, and against a busy image/video backdrop. Passing over a grey desktop is not passing.
- Color MUST NOT be the only carrier of meaning. Status, selection, errors, and required fields need a second channel: icon, text, weight, shape, or position.
- Disabled state MUST be conveyed by more than low opacity alone (also: no hover, no pointer affordance, `aria-disabled`/equivalent).
- Semantic colors MUST keep their meaning everywhere: `danger` never decorates a neutral action.
- Dark mode MUST NOT be a filter/inversion of light mode. Elevated glass surfaces get *lighter* in dark mode, not darker.

### 2.5 Layer model & elevation

Elevation here means **layer**, not drop-shadow depth.

| Layer | Contents | Material |
|---|---|---|
| 0 — Content | documents, lists, media, canvas | opaque, never glass |
| 1 — Chrome | bars, sidebars, docks, panels | **glass** |
| 2 — Transient | menus, popovers, tooltips, inline pickers | **glass**, one step brighter/tighter |
| 3 — Modal | sheets, dialogs | glass, becoming more opaque as it takes full focus |
| 4 — System | notifications, toasts, overlays | glass, highest contrast guarantee |

**Rules**
- Glass MUST NOT be stacked on glass with nothing between. Two frosted layers directly adjacent read as mud — use the layer's own brightness/tint step, or insert content/separator. Stacked glass is P1.
- Shadows MUST come from the layer token, not be hand-tuned per component. Three different shadows on three sibling cards is P1.
- A higher layer MUST NOT be visually dimmer than the layer below it.

### 2.6 Motion tokens

Derive these from the codebase (§0.4). If a project constant exists, **use it**. Defaults only for gaps:

| Token | Duration | Use |
|---|---|---|
| `motion-instant` | 80–100 ms | hover tint, pressed state, focus ring |
| `motion-fast` | 150–200 ms | toggles, checkboxes, small reveals, tooltips |
| `motion-base` | 250–300 ms | popovers, menus, dropdowns, toasts, tab switch |
| `motion-slow` | 350–450 ms | sheets, dialogs, panel slide, screen push |
| `motion-ambient` | 600 ms–∞ | loaders, shimmer, breathing, background drift |

| Easing | Curve | Use |
|---|---|---|
| `ease-out` | `cubic-bezier(0.2, 0, 0, 1)` | entering, expanding, appearing |
| `ease-in` | `cubic-bezier(0.4, 0, 1, 1)` | exiting, collapsing, dismissing |
| `ease-in-out` | `cubic-bezier(0.4, 0, 0.2, 1)` | moving between two on-screen positions |
| `spring-snappy` | ~stiffness 400 / damping 30 | direct manipulation, drag release, toggles |
| `spring-soft` | ~stiffness 180 / damping 24 | sheets, large panels, morphs |

**Rules**
- MUST NOT use `linear` for anything except continuous rotation and progress.
- Entrances use ease-out; exits use ease-in; exits are typically **~70%** of the entrance duration.
- Anything the user drags MUST be spring-based and track the input 1:1 while held.
- MUST NOT animate `width`, `height`, `top`, `left`, or layout-affecting properties when a transform/opacity equivalent exists. Layout-animating properties on a per-frame animation are P1 (performance).

---

## 3. FROSTED GLASS MATERIAL RULES

The material itself is frozen (§1.1). These rules govern **where** and **how** it is applied.

### 3.1 One recipe, variants by role

- There is **one** glass recipe. Role variants (chrome / transient / modal / clear) are **parameterized steps of that recipe**, not new recipes.
- A **clear/utility** variant (minimal diffusion, maximum transparency) SHOULD exist for surfaces floating over photos and video; if the project has one, use it there. If it does not, flag P3 rather than inventing a second recipe.
- Any component defining its own blur/backdrop inline instead of referencing the shared material is **P1** — consolidate it.

### 3.2 Glass belongs to chrome

- Glass MUST be applied to the functional/navigation layer: bars, sidebars, toolbars, docks, panels, menus, popovers, sheets, floating controls, overlays.
- Glass MUST NOT be applied to content: list row backgrounds en masse, body text containers, table cells, canvas, media. Content is the thing the glass refracts; if everything is glass, nothing is.
- Glass MUST NOT be applied to **both** a container and its direct child (§2.5).
- Decorative glass on non-interactive ornament is P2 noise — flag, don't silently strip.

### 3.3 Edges and separation

- Every glass surface MUST have the system's border/highlight treatment, so it separates from content without a hard line.
- Where scrolling content passes under a glass bar, a **scroll edge treatment** MUST exist — a progressive fade/blur ramp at the boundary so text never collides with text. Missing scroll-edge handling under a bar is **P1**.
- Glass MUST NOT be bounded by an opaque 1 px stroke that fights the refraction.

### 3.4 Legibility over glass

In priority order, when text on glass fails contrast:

1. Increase weight one step, or size one step.
2. Apply a **content-local** legibility layer (a tight scrim/vibrancy behind the text run only).
3. Increase the material's own tint step **via the existing variant ladder** — only if the project already defines a more-opaque step.
4. Flag `NEEDS-DECISION`.

Never: remove blur, drop to a solid fill, or add a full-surface black/white overlay.

### 3.5 Background extension

Where content sits beside a glass sidebar or inspector, the content's background SHOULD extend (mirrored + blurred) beneath it, so the glass has something to refract instead of floating on void. A sidebar over an empty background is P2.

### 3.6 Performance guardrails

- Glass surfaces MUST be composited, not re-rasterized per frame. Blur applied inside a per-frame animated subtree is P1 — hoist it.
- Animated glass MUST animate transform/opacity, never the blur radius, unless the project already does so deliberately.
- Combine adjacent glass elements into a single glass container/group where the toolkit supports it, instead of N independent blurred layers.
- Offscreen glass MUST NOT be rendered. Hidden panels keeping a live blur are P1.

---

## 4. LAYOUT

### 4.1 Safe areas and insets

- Content MUST respect system insets: title bars, status bars, notches/cutouts, home indicators, docks, rounded display and window corners, on-screen keyboards.
- Interactive elements MUST NOT sit in the corner-radius cut of a window/display, where they are partially clipped or hard to hit.
- MUST NOT hard-code inset values. Read them from the platform/toolkit.
- Scroll views MUST extend their *content* edge-to-edge under bars (so the glass has material to refract) while keeping their *interactive and text* content inside the safe area.
- When a keyboard or input panel appears, the focused field MUST remain visible, and the scroll container MUST regain the inset on dismissal.

### 4.2 Margins and columns

| Width class | Edge margin | Max content width |
|---|---|---|
| Compact (phone-like, < 600) | `space-4` (16) | full |
| Medium (tablet portrait, 600–900) | `space-5` (20) | ~700 for reading |
| Expanded (tablet landscape / small desktop, 900–1400) | `space-6` (24) | ~800 for reading |
| Large (desktop, > 1400) | `space-6`+ | ~900 for reading; use columns/inspector instead of stretching |

**Rules**
- Elements aligned on the same visual column MUST share one margin value. Mixed margins down a screen edge are P1.
- Reading content MUST NOT stretch to full width on large displays (§2.3).
- Layout MUST be driven by **available size**, never by device identity. Any `if device == …` branch controlling layout is P1 — convert to a size/width-class check.
- Grids MUST reflow by changing column count at breakpoints, not by letting items distort.

### 4.3 Alignment

- Labels and controls in a form MUST share a baseline or a consistent vertical rhythm.
- Icons paired with text MUST be optically centered to the text's cap height, not the line box.
- A column of list rows MUST have identical left inset for icon, text, and accessory, regardless of which accessories are present.
- Centered text is for short strings only; never for paragraphs or left-to-right scan columns.

### 4.4 Density

- One density per surface. A dense table and a spacious card MUST NOT share a row group.
- If a compact/comfortable density mode exists, every affected component MUST respond to it. Partial coverage is P1.

### 4.5 Resizing

- Windows/panes MUST resize **continuously**, not snap between preset sizes.
- Every layout MUST remain usable from its declared minimum size to full screen, with no overlap, clipping, or unreachable controls.
- Multi-column layouts MUST collapse gracefully: inspector first, then sidebar to overlay, then single column.
- Split/resizable dividers MUST have a grab area of at least **8 pt** (visually thinner is fine) and MUST remember their position.

---

## 5. INPUT, HIT TARGETS, AND STATES

### 5.1 Target sizes

| Input | Minimum target |
|---|---|
| Touch | **44 × 44 pt** |
| Pointer | **28 × 28 pt** |
| Remote / focus-driven | focusable region ≥ 44 pt with visible focus growth |

**Rules**
- Visual size may be smaller than the target; the **hit area** MUST meet the minimum via padding/hitslop.
- Adjacent targets MUST have ≥ **8 pt** of separation or non-overlapping hit areas. Destructive actions MUST NOT be adjacent to high-traffic ones.
- Primary actions MUST be reachable in the comfortable zone for the form factor (bottom/edge for touch; top bar/menu for pointer).
- Drag handles, resize edges, and close buttons MUST meet the same minimums.

### 5.2 The required state matrix

**Every interactive element MUST implement every applicable state.** A missing state is P1; a missing *animated transition* between states is P2 (and you add it — §12).

| State | Required | Notes |
|---|---|---|
| Rest | always | |
| Hover | pointer only | MUST NOT shift layout or move the element |
| Focus (keyboard) | always | visible ring, 3:1 contrast, never `outline: none` with no replacement |
| Pressed / active | always | immediate (`motion-instant`), on press not release |
| Selected | where applicable | distinct from hover **and** from focus |
| Disabled | where applicable | non-interactive, not focusable as an action, reason available |
| Loading | async actions | in-place, non-blocking, no layout jump |
| Error | inputs & actions | text + icon, adjacent to the cause |
| Empty | collections | §16 |
| Dragging | draggable items | lifted state + drop target highlight |

**Rules**
- Hover MUST NOT be the only way to discover an action on a touch-capable target.
- Focus and hover MUST be visually distinguishable.
- Pressed feedback MUST appear within **100 ms** of input.
- A control that triggers async work MUST become non-repeatable (disabled or loading) immediately — double-submit is **P0**.

### 5.3 Keyboard

- Every action MUST be reachable by keyboard. Pointer-only affordances are **P0 accessibility**.
- Tab order MUST follow visual order. MUST NOT include hidden/offscreen elements.
- Focus MUST be trapped inside modals, and MUST return to the invoking element on dismiss.
- `Esc` dismisses the topmost transient layer. `Enter` activates the default action. `Space` toggles. Arrow keys move within a group (list, segmented control, menu) — not between groups.
- Standard shortcuts MUST NOT be overridden or re-bound to non-standard meanings.
- Destructive actions MUST NOT be the focused default.

### 5.4 Pointer & gesture

- Cursor MUST change to reflect affordance: pointer/hand for actions, text I-beam for text, resize cursors on edges, grab/grabbing on draggables.
- Custom gestures MUST have a visible, non-gesture equivalent.
- Scroll MUST be momentum-consistent with the platform; MUST NOT hijack or rubber-band override.
- Long-press/right-click context menus MUST surface the same top actions as the item's swipe or inline actions.
- Hit-testing MUST NOT be blocked by invisible overlays. Any full-size transparent catcher intercepting input is P1.

---

## 6. NAVIGATION ARCHITECTURE

### 6.1 Per form factor

| Form factor | Primary navigation | Secondary |
|---|---|---|
| Compact / phone-like | bottom bar, 3–5 destinations, labels always visible | push stack, modal sheets |
| Medium / tablet-like | sidebar (collapsible) **or** bottom bar adapting into sidebar | split view, inspector |
| Expanded / desktop | persistent **edge-to-edge** sidebar + unified top toolbar + menu bar | split view, inspector, tabs |

**Rules**
- The same app MUST present **one** information architecture across form factors — the presentation adapts, the structure does not. Different destination sets per size is P1.
- Navigation MUST be on the chrome layer, visually separate from content (§3.2).
- Current location MUST be unambiguous at all times (selected state + title).
- Back/up MUST always exist and MUST be predictable; MUST NOT skip levels or exit the app unexpectedly.
- Navigation depth SHOULD stay ≤ 3 levels before a reorganization is warranted; deeper nesting is P3.
- Search, if a top-level destination, goes at the **trailing/last** position.
- Tab/sidebar items MUST NOT change order, label, or icon between sessions or states.

### 6.2 Sidebars

- Sidebars MUST be **edge-to-edge** within the window (full height, flush), not floating islands with their own shadow box.
- Sidebar icons MAY be colored, and MUST be consistent: all colored or all monochrome within one sidebar.
- Collapsed/expanded state MUST persist, and MUST animate (§12.6).
- Sidebar selection MUST survive content refresh.
- In compact widths the sidebar becomes an overlay with a dismissing backdrop, not a squeezed 80 pt column.

### 6.3 Bars

- A bar MUST NOT contain more than one title.
- Bar height MUST NOT be hard-coded; bars may shrink/expand on scroll and must not break layout when they do.
- If the bar minimizes on scroll, it MUST expand again on reverse scroll, and MUST NOT trap the user with no way to reveal it.
- Floating bars MUST be inset from the edge with a radius concentric to the window (§2.2).

### 6.4 Menus (desktop)

- A menu bar MUST expose every command in the app, including ones available only in toolbars or context menus.
- Menu items MUST use title case, enable/disable contextually (never disappear), and show their shortcut.
- Destructive items MUST be separated and SHOULD be last in their group.
- Common actions SHOULD carry their standard icon; MUST NOT mix icon and no-icon items within one group.
- Submenus MUST NOT exceed one level of nesting.

---

## 7. TOOLBARS & COMMANDS

- Toolbar MUST be **uniform** across the window: one material, one row, one alignment rhythm.
- Toolbar items MUST be **grouped by function**, and groups MUST be visually separated (shared background per group, spacer between groups). Four unrelated buttons sharing one background is P1; so is four identical buttons each in its own container.
- Groupings and item placement MUST be consistent across platforms/form factors of the same app.
- Within a group, MUST NOT mix text labels and icon-only items.
- Every icon-only item MUST have an accessible label and a tooltip/help tag.
- Hiding a toolbar item MUST hide the **item**, not just its content — no empty slots or ghost gaps.
- Overflow MUST collapse into a single "More" affordance, in priority order, and MUST NOT drop commands silently.
- The most frequent action gets the most prominent placement; MUST NOT place a destructive action in the primary slot.

---

## 8. CONTROLS

### 8.1 Universal rules

- Use the platform/system control where one exists. A custom reimplementation of a standard control is P3 unless it is part of the design system — then it MUST implement the full state matrix (§5.2), keyboard behaviour, and accessibility role of the standard one.
- Controls MUST NOT hard-code their own height/padding outside tokens.
- Control dimensions within one bar or row MUST match. A 32 pt button beside a 36 pt field is P1.
- Label text MUST be a verb phrase for actions ("Save", "Add Device"), a noun for state.
- MUST NOT use more than **one** filled/prominent button per view region.
- Icon + label pairs MUST keep a consistent order and gap throughout the app.

### 8.2 Buttons

| Variant | Use | Count per region |
|---|---|---|
| Prominent / filled | the single primary action | 1 |
| Standard / glass | regular actions | many |
| Plain / borderless | low-emphasis, inline, in-bar | many |
| Destructive | delete/remove, always explicitly styled | sparing |

- Loading state MUST replace the label in place and MUST NOT change the button's width.
- Minimum horizontal padding `space-3`; MUST NOT let a label touch the edge.
- Pressed state MUST have a scale or tint response, animated with `motion-instant`.

### 8.3 Toggles, checkboxes, radios

- Toggle = immediate effect, no confirm. Checkbox = staged change, applied on submit. MUST NOT be interchanged.
- The knob/check MUST animate (`motion-fast`, `spring-snappy`), and the track MUST cross-fade, not jump.
- The full label is part of the hit target.
- Mixed/indeterminate state MUST exist where a parent governs children.

### 8.4 Sliders & steppers

- The thumb MUST animate on grab (grow / material shift) and MUST track input 1:1.
- MUST show the current value, either persistently or on interaction.
- Keyboard: arrows = one step, Page = large step, Home/End = bounds.
- Steppers MUST support press-and-hold acceleration, and MUST disable at bounds rather than wrap silently.

### 8.5 Text fields

- Every field MUST have a persistent visible label. Placeholder-as-label is **P0 accessibility**.
- Placeholder is an example, not an instruction.
- MUST declare the right input type/keyboard, autocomplete, and autocapitalization.
- Validation MUST fire on blur or submit, not per keystroke; clearing an error MUST be immediate once valid.
- Error text MUST sit adjacent to the field, be programmatically associated with it, and MUST NOT cause the layout to jump — reserve the space.
- Focus MUST show both the ring and (if the design uses it) a border/material shift, animated `motion-fast`.
- Multi-line fields MUST grow to a cap, then scroll internally.

### 8.6 Segmented controls, pickers, dropdowns

- Selection MUST **slide** between segments, not teleport (`motion-base`, `spring-snappy`).
- Segment widths SHOULD be equal; labels MUST NOT truncate — if they do, the control is the wrong choice.
- ≤ 5 segments; beyond that use a dropdown/menu.
- Dropdowns MUST open adjacent to their trigger, MUST flip when near a viewport edge, and MUST close on `Esc`, outside-click, and selection.
- The trigger MUST display the current selection, not a static placeholder.

### 8.7 Progress

- Determinate whenever a percentage is knowable; indeterminate otherwise.
- MUST NOT show a spinner for anything under ~400 ms — flashing loaders are worse than none.
- Operations over ~2 s MUST show progress plus what is happening; over ~10 s MUST be cancellable.
- Skeletons MUST match the final layout's geometry so there is no reflow on load.

---

## 9. LISTS, TABLES, FORMS

### 9.1 Lists

- Row height MUST be consistent within a section; variable-height rows MUST still share insets and alignment.
- Rows MUST be generous: minimum touch height **44 pt**, pointer **28 pt**, with `space-3` vertical padding.
- Separators MUST be inset to align with text, not icons, and MUST be absent after the last row.
- Section headers: title case, sticky if the list is long, and visually distinct from rows.
- Grouped sections MUST use `radius-lg` and MUST clip their children's corners accordingly (§2.2).
- Row accessory (chevron, toggle, value) MUST be right-aligned and vertically centered, and MUST be consistent per row type.
- Tap target = the whole row when the row navigates. A navigating row whose only hit area is the chevron is P1.
- Swipe actions MUST mirror the context menu's top actions.
- Selection, reorder, and delete MUST all animate (§12.6).
- Long lists MUST be virtualized, and MUST preserve scroll position across navigation.

### 9.2 Tables

- Column headers MUST be sortable where sorting makes sense, with a visible sort indicator and direction.
- Numeric columns right-aligned with tabular figures; text left-aligned; MUST NOT center data columns.
- Row hover/selection MUST span the full row width.
- Resizable columns MUST persist widths; MUST NOT allow a column to collapse to unreadable.
- Horizontal scroll MUST pin the identifying first column where the table is wider than the viewport.

### 9.3 Forms

- Group related fields into sections with headers; MUST NOT present a flat wall of inputs.
- One column for inputs; side-by-side only for naturally paired short fields.
- Required vs optional MUST be marked consistently — mark whichever is rarer, and say which convention is used.
- Submit MUST be reachable without hunting; on long forms it is pinned or at a predictable end.
- MUST NOT disable submit without telling the user what is missing.
- Destructive/irreversible submits MUST confirm, and the confirm MUST name the specific object and consequence.
- Field order MUST follow a logical/real-world sequence, and MUST match tab order.
- In-progress input MUST survive incidental navigation, orientation change, and resize.

---

## 10. MODALS: SHEETS, DIALOGS, POPOVERS, TOASTS

### 10.1 Choosing the right one

| Need | Use |
|---|---|
| Focused multi-step task | Sheet (half or full) |
| Short decision, blocking | Dialog / alert |
| Contextual options or detail, non-blocking | Popover / menu |
| Transient confirmation | Toast / inline status |
| Choice originating from a specific control | Action sheet anchored to that control |

### 10.2 Rules

- Modality MUST be justified. Anything that can be inline SHOULD be inline.
- MUST NOT stack modals. A modal opening a modal is P1 — restructure or use a step flow inside one sheet.
- Every modal MUST be dismissible by: its own close/cancel control, `Esc`, and (for non-destructive sheets) backdrop click or drag-down.
- Dismissing with unsaved changes MUST confirm before discarding.
- Sheets MUST animate in from their edge with `motion-slow` / `spring-soft`, and out faster; MUST be interruptible mid-gesture.
- Half sheets MUST be inset from the display/window edge, with content peeking behind them; when expanded to full height they become more opaque to hold focus.
- Sheet corners use `radius-xl`+; inner content MUST respect concentricity and MUST NOT collide with the corner curve.
- Dialogs: ≤ 3 actions, primary trailing (platform convention), destructive clearly styled, title is a question or statement — not "Warning".
- Popovers MUST have a visible relationship to their source (anchor/arrow or adjacency) and MUST reposition on resize rather than detach.
- Action sheets MUST originate from the invoking control, not from the screen edge.
- Toasts: ≤ 1 at a time, auto-dismiss 3–5 s, MUST NOT cover the action that spawned them, MUST NOT carry the only copy of critical information, and MUST be pausable/dismissible.
- Focus MUST move into the modal on open and back to the trigger on close (§5.3).
- The backdrop MUST NOT fully defeat the glass of the layer beneath — use the project's existing scrim step.

---

## 11. SEARCH

- Search placement MUST follow the form factor: trailing in the toolbar for pointer/large, bottom-reachable or top-of-content for touch, dedicated trailing destination if it is top-level.
- The field MUST remain visible when the keyboard/input panel appears.
- Results MUST update live (debounced ~150–250 ms) or on submit — pick one and be consistent.
- MUST show: a loading state, a zero-results state naming the query with a recovery suggestion, and a clear/reset affordance.
- Recent/suggested searches SHOULD appear on focus before typing.
- Scoping (filters, tokens) MUST be visible, and active filters MUST be removable individually.
- Keyboard: arrows traverse results, `Enter` opens the highlighted one, `Esc` clears then closes.
- Search MUST NOT lose the user's place in the underlying content on cancel.

---

## 12. MOTION & ANIMATION

**This section is additive. Existing motion is frozen (§1.2); your job is to make coverage complete and consistent.**

### 12.1 Principles

- Motion MUST explain a change: where something came from, where it went, what caused it, what is still happening.
- Motion MUST NOT be decorative on frequently repeated actions.
- Elements MUST animate **from** their origin point — a popover grows from its trigger; a detail view expands from its row. Fading in from nowhere where a spatial relationship exists is P2.
- Motion MUST be interruptible. An in-flight animation MUST reverse or retarget on new input, never queue or block.
- Transitions MUST be reversible: the exit is the entrance played backwards, at ~70% duration.
- Anything the user drags MUST follow the finger/pointer exactly, with the release handing off to a spring that preserves velocity.

### 12.2 Timing discipline

- Use only `motion-*` tokens (§2.6). An ad-hoc `420ms` is P1.
- Latency feedback is `motion-instant` — perceived responsiveness beats elegance.
- Larger travel = longer duration, but cap at `motion-slow`; nothing routine exceeds ~450 ms.
- Stagger lists at **20–40 ms** per item, capped at ~8 items, then the rest appear together.

### 12.3 What to animate

- Prefer `transform` and `opacity`. Animating layout properties per frame is P1 (§2.6).
- MUST NOT animate blur radius, backdrop, or shadow spread per frame (§3.6).
- Animate **into** the compositor: promote the animated layer once, not per frame.

### 12.4 Shared-element & morph

- A persistent object moving between contexts MUST morph/translate, not cross-fade — the identity has to survive the transition.
- Shared-element transitions MUST match corner radius, aspect ratio, and content position at both ends, or they will visibly pop.
- Where a control expands into a surface (button → menu, row → sheet), the surface SHOULD emerge from the control's geometry.

### 12.5 Continuous & ambient

- Loaders, shimmers, pulses, and background drift MUST be `linear` or symmetric, seamlessly looping, and MUST stop when offscreen or when the work completes.
- Ambient motion MUST NOT compete with content or draw the eye during reading.
- Scroll-linked motion MUST be driven by scroll position, not by timers, and MUST NOT make scrolling feel heavy.

### 12.6 Required animation inventory — ADD IF MISSING

Audit every item. Missing = **P2, add it**, using existing tokens and curves.

**Feedback**
- [ ] Press/active response on every button, row, tile, and tab
- [ ] Hover tint/lift on every pointer-targetable element
- [ ] Focus ring appearance (fade/scale, not instant pop-in)
- [ ] Toggle knob travel + track cross-fade
- [ ] Checkbox/radio check draw-on
- [ ] Slider thumb grab/release response
- [ ] Field focus border/material transition
- [ ] Error shake or slide-in for validation failure
- [ ] Disabled ↔ enabled cross-fade

**Navigation**
- [ ] Screen push/pop with directional travel
- [ ] Tab/segment switch with content cross-fade or slide, and indicator slide
- [ ] Sidebar collapse/expand with content reflow
- [ ] Bar shrink/expand on scroll
- [ ] Split-view column reflow on resize
- [ ] Back gesture tracking input 1:1, with velocity-aware completion

**Surfaces**
- [ ] Sheet in/out from edge, drag-tracking, interruptible
- [ ] Dialog in/out (scale + fade from center or from source)
- [ ] Popover/menu grow from anchor
- [ ] Tooltip delayed fade (~400–600 ms delay in, fast out)
- [ ] Toast slide + fade, and auto-dismiss exit
- [ ] Backdrop/scrim fade matched to its surface's timing

**Collections**
- [ ] List item insert (height + fade), delete (collapse), reorder (sibling shift)
- [ ] Selection state transition
- [ ] Swipe-action reveal tracking the gesture
- [ ] Stagger on first appearance
- [ ] Pull-to-refresh / refresh indicator
- [ ] Expand/collapse of disclosure rows and accordions

**Content**
- [ ] Skeleton → content cross-fade with no reflow
- [ ] Image load fade-in
- [ ] Empty ↔ populated transition
- [ ] Count/number changes rolling or cross-fading, not snapping
- [ ] Progress bar advancing smoothly rather than stepping
- [ ] Theme (light/dark) change cross-fade

**System**
- [ ] Window open/close/minimize
- [ ] Notification/overlay entrance
- [ ] Workspace/space switch
- [ ] Launcher/overview open/close
- [ ] Lock/unlock transition

### 12.7 Motion anti-patterns (P1)

- Two durations for the same kind of transition in different places
- An element that animates in but disappears instantly
- Animation on the critical path of a frequent action (adds perceived latency)
- Animation that fires on every data refresh, not just on user-visible change
- Nested animations with mismatched easing (parent and child fighting)
- Motion that moves layout and causes the user to mis-tap
- Infinite animation on something that has finished

---

## 13. ACCESSIBILITY

Non-negotiable. Accessibility outranks everything except the §1 invariants (§0.3), and in practice never actually conflicts with them.

### 13.1 Semantics

- Every element MUST expose a correct **role**, **name**, **value**, and **state** to the accessibility layer.
- Icon-only controls MUST have a label regardless of what is shown visually.
- Decorative graphics MUST be hidden from assistive tech.
- Headings MUST form a correct, non-skipping hierarchy.
- Grouped controls (radio sets, segmented controls, toolbars, lists) MUST be exposed as groups with a group label.
- Dynamic changes MUST be announced: loading finished, error appeared, item deleted, N results found.
- Modal open MUST be announced and MUST isolate the background from traversal.

### 13.2 Vision

- Contrast per §2.4, verified **on glass** against worst-case backdrops.
- MUST support increased-contrast and reduced-transparency settings (§17.3).
- MUST support text scaling to 200% (§2.3) and bold-text settings.
- MUST NOT convey meaning by color alone (§2.4).
- Focus indicator MUST be visible on every focusable element, against every background it can appear over.

### 13.3 Motor

- Targets and spacing per §5.1.
- Every gesture MUST have a single-pointer, non-timed alternative.
- MUST NOT require press-and-hold, double-tap, drag, or multi-finger input as the only path.
- Timed interactions MUST be extendable or disableable.
- Click/tap MUST activate on release within the target, allowing the user to slide off to cancel.

### 13.4 Cognitive

- Language MUST be plain; errors MUST state what happened and what to do.
- Destructive actions MUST be reversible (undo) or confirmed.
- MUST NOT auto-advance, auto-submit, or auto-dismiss anything carrying information the user needs.
- Consistent placement: the same action lives in the same place on every screen.

### 13.5 Audit requirement

For every screen, the report MUST state: keyboard-traversable (y/n), screen-reader-coherent (y/n), 200% text (y/n), reduced transparency (y/n), reduced motion (y/n), contrast failures (list).

---

## 14. ICONOGRAPHY

- One icon family. Mixed sets (different stroke weights, corner styles, optical sizes) in one surface is P1.
- Stroke weight MUST match the adjacent text weight optically.
- Icons MUST be optically sized and aligned, not box-aligned — equalize visual mass, not bounding boxes.
- A given concept MUST use one icon everywhere, and one icon MUST NOT mean two things.
- Standard/system meanings MUST be respected (share, search, settings, delete, back).
- Icons MUST be legible at their smallest rendered size; MUST NOT scale a detailed icon down.
- Icons MUST support the current text color and weight contexts, including high contrast.
- Icon-only MUST be reserved for universally understood actions; otherwise pair with a label.
- App/launcher icons MUST be layered and consistent across the sizes and appearance variants the system renders, with key elements centered to survive masking.

---

## 15. CONTENT & COPY

- Sentence case for body, labels, placeholders, and descriptions. Title case for titles, menu items, and section headers. Pick per role and be consistent — mixed casing in one list is P1.
- Buttons name their outcome ("Delete Backup"), not a generic ("OK", "Submit", "Yes").
- MUST NOT use "Are you sure?" alone — state the consequence.
- Error messages: what happened, why if knowable, what to do next. No codes without prose, no blame, no stack traces in the UI.
- Terminology MUST be consistent — one word per concept across the whole UI.
- Numbers, dates, times, and units MUST be localized and MUST respect system formats.
- Truncation MUST never be the only access to a value (§2.3).
- Text MUST be externalized for translation, and layouts MUST survive **+40%** string length and RTL mirroring (direction, icon flipping, alignment, gesture direction).
- Empty/zero states MUST NOT say "No data".

---

## 16. STATES: EMPTY, LOADING, ERROR, OFFLINE, FIRST RUN

Every collection, view, and async surface MUST define all applicable states. A screen with only a happy path is P1.

| State | Requirements |
|---|---|
| **First run** | Explains the surface's purpose and offers the primary action; MUST NOT be a blank screen or a wall of modals |
| **Empty (no items yet)** | Icon/illustration + one line of explanation + the action that fills it |
| **Empty (filtered to nothing)** | Says which filter/query caused it + a clear/reset action; MUST be distinct from "no items yet" |
| **Loading (first)** | Skeleton matching final geometry; no spinner under ~400 ms |
| **Loading (more)** | In-place indicator; MUST NOT replace existing content |
| **Refreshing** | Non-blocking indicator; existing content stays interactive |
| **Partial** | Show what loaded, mark what failed, offer retry for the failed part only |
| **Error** | Human message + retry; MUST NOT discard user input; MUST NOT be a modal if inline works |
| **Offline** | Persistent, non-modal indicator; disable or queue the actions that need network, and say which |
| **Permission denied** | Explains what is blocked, why it is needed, and how to grant it |
| **Success** | Confirmed in place or by toast; MUST NOT require dismissing a modal to continue |

All state changes MUST be animated per §12.6.

---

## 17. THEMING & USER SETTINGS

### 17.1 Light / dark

- Both MUST be fully supported, following the system setting by default, with a manual override available.
- Dark mode MUST use designed values, not an inversion (§2.4).
- Theme change MUST be live, with no restart, no flash of wrong theme, and a cross-fade (§12.6).
- Every asset, icon, illustration, and glass variant MUST have both appearances.

### 17.2 Accent / tint

- A user accent color, if supported, MUST propagate to every accent use site: selection, focus ring, active tab, prominent buttons, sidebar icons.
- Accent MUST remain contrast-safe; derive hover/pressed/disabled variants from it programmatically with contrast clamping.

### 17.3 Reduced transparency / increased contrast

- When the user asks for reduced transparency, glass surfaces MUST fall back to the **project's defined opaque equivalent** of the same surface — same geometry, same layer, same shadows, same motion. This is a parallel branch; the default glass path MUST remain untouched (§1.1).
- Increased contrast MUST strengthen separators, borders, and text contrast, and MAY increase material tint — but MUST NOT remove the material.
- If no opaque fallback is defined for a glass surface, that is **P1**: add one derived from the existing tint/fill tokens, and report it.

### 17.4 Reduced motion

- When reduced motion is on, animations MUST be **substituted, not deleted**: cross-fade in place of travel, instant state change for decorative motion, and continuous/ambient motion stopped.
- Functional motion that communicates state (progress, loading) MUST remain, in a non-oscillating form.
- The default motion path MUST be unchanged by this work (§1.2).
- Any animation that has no reduced-motion branch is P1.

### 17.5 Other settings

- Text size, bold text, display scaling, and transparency/motion settings MUST all be honored live, without restart.
- The UI MUST remain correct at the extremes of each setting, and combinations of them.

---

## 18. PERFORMANCE BUDGETS (UX-visible only)

- Press feedback within **100 ms**.
- Any navigation or view change showing something within **200 ms** (skeleton counts).
- Sustained **60 fps** (or display refresh) during scroll, drag, and all transitions; no dropped frames on the compositor path.
- Scroll MUST NOT jank on glass surfaces — blur hoisted and composited (§3.6).
- MUST NOT block the UI thread on I/O, layout thrash, or synchronous work during animation.
- Offscreen and hidden surfaces MUST NOT animate or render.
- Lists MUST be virtualized beyond ~100 rows.
- Images MUST be decoded off-thread and sized to their display size.

---

## 19. AUDIT CHECKLIST

Run this per **screen/window**, and then per **component**. Record pass / fail / N-A with severity.

### 19.1 Per screen

```
[ ] Safe areas & insets respected; nothing clipped by corners or bars
[ ] Edge margins consistent down both edges
[ ] Content respects max reading width
[ ] Layout driven by size class, not device identity
[ ] Usable from minimum size to maximized, continuously resizable
[ ] Glass only on chrome; content layer opaque
[ ] No glass-on-glass adjacency
[ ] Scroll edge treatment present under every bar
[ ] Background extension behind sidebar/inspector
[ ] All radii concentric, root to leaf
[ ] One title; navigation position unambiguous
[ ] All spacing from tokens
[ ] All type from named roles; survives 200%
[ ] All color from semantic tokens; contrast verified on glass, light + dark + busy
[ ] Every state defined: first-run, empty, filtered-empty, loading, refreshing, partial, error, offline, success
[ ] Keyboard: full traversal, visible focus, logical order, Esc/Enter correct
[ ] Screen reader: roles, names, values, states, announcements
[ ] Reduced transparency branch exists
[ ] Reduced motion branch exists
[ ] Entrance/exit animation present and tokenized
[ ] 60 fps on scroll and transitions
[ ] RTL + long-string safe
```

### 19.2 Per component

```
[ ] Uses shared material by reference (no inline blur)
[ ] Uses motion tokens (no ad-hoc durations/curves)
[ ] Full state matrix implemented (§5.2)
[ ] Every state transition animated (§12.6)
[ ] Hit target ≥ 44 (touch) / 28 (pointer), with ≥8 separation
[ ] Keyboard operable; focus visible; correct key semantics
[ ] Accessible role/name/value/state
[ ] Dimensions consistent with siblings
[ ] Radius concentric with its container
[ ] No hard-coded spacing, color, type, or size
[ ] No layout shift on any state change
[ ] Loading/disabled prevents double-activation
[ ] Icon family, weight, and optical alignment consistent
[ ] Label copy follows §15 casing and verb rules
[ ] Light, dark, high-contrast, reduced-transparency, reduced-motion all correct
```

### 19.3 Cross-cutting sweeps

Run these as global searches, not per screen:

```
[ ] Hard-coded colors (hex/rgb) outside token files
[ ] Hard-coded spacing/size/radius values
[ ] Hard-coded font sizes
[ ] Inline blur/backdrop definitions
[ ] Duration or easing literals
[ ] `linear` easing on non-continuous animation
[ ] Animated layout properties (width/height/top/left/margin)
[ ] `outline: none` / focus suppression with no replacement
[ ] Placeholder used as the only label
[ ] Device-identity branches controlling layout
[ ] Missing accessible labels on icon-only controls
[ ] Missing reduced-motion / reduced-transparency branches
[ ] Duplicated component implementations that should be one
[ ] ALL-CAPS section headers mixed with title case
[ ] Non-tabular figures in updating numerals
```

---

## 20. REPORT TEMPLATE

Produce this as `UI-AUDIT-REPORT.md`.

```markdown
# UI/UX Conformance Audit

## Summary
- Screens audited: N
- Components audited: N
- Fixed: N (P0: n, P1: n, P2: n)
- Flagged, not changed: N (P3 / NEEDS-DECISION)
- Invariant conflicts logged: N

## Invariant verification
- Glass material definitions touched: NONE  ← must read NONE
- Existing animations modified or removed: NONE  ← must read NONE
- Animations added: N (listed below)
- Opaque/reduced-transparency fallbacks added: N
- Reduced-motion branches added: N

## Fixes applied
| # | Severity | Area | Rule | What was wrong | Change | Files |
|---|---|---|---|---|---|---|

## Animations added
| # | Element | Event | Property | Token used | Curve | Rationale (§12.6 line) |
|---|---|---|---|---|---|---|

## Flagged — needs a human decision
| # | Area | Rule | Observation | Options | Why not auto-fixed |
|---|---|---|---|---|---|

## Invariant conflicts
| # | Rule that conflicted | Invariant it would have violated | Options presented |
|---|---|---|---|

## Accessibility matrix
| Screen | Keyboard | Screen reader | 200% text | Reduced transparency | Reduced motion | Contrast failures |
|---|---|---|---|---|---|---|

## Tokens created
| Token | Value | Why | Replaced N literals |
|---|---|---|---|

## Remaining debt, ranked
1. …
```

---

## 21. CHANGE POLICY

**Fix without asking:**
- Replacing literals with existing tokens
- Correcting spacing, radius concentricity, alignment, dimension mismatches
- Adding missing states from §5.2 and §16
- Adding missing animations from §12.6 using existing tokens
- Adding accessible labels, roles, focus handling, keyboard support
- Adding reduced-motion and reduced-transparency branches
- Fixing contrast via weight/size/local legibility layer
- Consolidating a duplicated inline material or motion definition into the shared one

**Flag, never do automatically:**
- Anything touching the glass recipe or an existing animation's values
- Changing information architecture, navigation structure, or destination sets
- Changing art direction: palette, type family, icon family, illustration
- Replacing a custom component with a system one, or vice versa
- Removing a feature or command, even a redundant one
- Changing copy meaning (casing and clarity fixes are fine; rewriting intent is not)
- Anything requiring a new dependency
- Anything that changes behaviour the user may rely on (shortcut bindings, defaults, persistence)

**Always, at the end:**
State explicitly that no glass material value and no existing animation was altered. If that statement cannot be made truthfully, revert the offending change and flag it instead.
