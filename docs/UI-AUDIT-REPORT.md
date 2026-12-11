# UI/UX Conformance Audit

The pass runs in three stages: uikit (the toolkit, which every app and the
window manager draws with), then the window manager, then the apps. This
report covers stage 1, uikit, with the Shine, window manager and Settings
changes it needed (rows 1–38); stage 2, the window manager and its shell
(rows 39–49); and stage 3, the apps, one at a time, with the uikit
changes they needed (rows 50–68). The system map is `UI-SYSTEM-MAP.md`.

## Summary
- Screens audited: the window manager's shell (stage 2); every app's screens and sheets (stage 3), each at desktop size, 200 % text, right to left and on a phone
- Components audited: 27 (every row of the map's component inventory)
- Fixed: 68 (P0: 7, P1: 35, P2: 26); stage 1: 38, stage 2: 11, stage 3: 19
- Flagged, not changed: 4 open (P3 / NEEDS-DECISION); 3 of stage 1's flags settled in stage 2, 5 in stage 3
- Invariant conflicts logged: 5, each settled by a decision taken with the project owner

## Invariant verification
- Glass material definitions touched: 3, each decided with the project owner (see Invariant conflicts): the recipe gathered into `Glass` with the WM's tint (0.55) as its default; an Increase contrast step (≥ 0.88); a solid Reduce transparency fallback. The blur itself (Shine) is untouched.
- Existing animations modified or removed: 2, decided with the project owner: the tab underline now slides between tabs instead of each tab drawing its own; the window manager's own lengths moved onto uikit's durations by kind (see Invariant conflicts). None removed.
- Animations added: 16 (listed below)
- Opaque/reduced-transparency fallbacks added: 3 (every `Backdrop`; dialogs' blur of the window under them; `WindowGlass`, solid with Reduce transparency or the Slate and Retro looks)
- Reduced-motion branches added: 1 shared branch (`MotionPrefs.reduced`: movement becomes a 0.15 s cross-fade wherever `motionOn` and `OverlayMotion` animate)

## Fixes applied
| # | Severity | Area | Rule | What was wrong | Change | Files |
|---|---|---|---|---|---|---|
| 1 | P1 | Tokens | §0.2 tokens | Spacing, radii, type sizes, durations and curves were literals | `Space`, `Radius`, `TextRole`, `Durations`, `Easings` as static constants | `core/Tokens.sau` |
| 2 | P1 | Colour | §2, §13 | No semantic colours for tertiary or disabled text, separators, accent states, focus ring, status inks | `Colors` semantic set and WCAG helpers | `core/Color.sau` |
| 3 | P1 | Type | §2 type | Heavier weights were faked or missing | Weights from the family's own files, nearest when missing; `Text.weight`, `bold`, `role` | `core/TextStyle.sau`, `painting/Paint.sau` |
| 4 | P2 | Glass | §3, §13 | No opaque fallback for Reduce transparency | `Backdrop.reduced`: same shape and motion, solid | `painting/Backdrop.sau` |
| 5 | P2 | Motion | §12, §13 | Reduce motion removed animation instead of softening it | A short cross-fade in place of movement | `animation/Animation.sau`, `overlays/Barrier.sau` |
| 6 | P0 | Accessibility | §13 | Controls had no roles, labels, values or states for a screen reader | Accessibility tree for every control; modal layers isolate; announcements; `SAULE_ACCESSIBILITY` writes it out | `framework/Accessibility.sau`, `core/Semantics.sau`, controls |
| 7 | P1 | Motion | §12 | Durations differed per control for the same kind of change | One duration per kind of change | `core/Tokens.sau`, controls |
| 8 | P1 | Button | §5 | One style; no destructive or plain; no loading state; focus colour off-token | Prominent, standard, plain, destructive; loading at the same width; disabled cross-fade; 28/44 pt minimum | `controls/Button.sau` |
| 9 | P2 | Checkbox, Radio, Toggle | §5.2 | No pressed state, no hover on the toggle, no mixed checkbox | Pressed and hover states, mixed checkbox, disabled cross-fade, shared focus ring, minimum hit height | `controls/Checkbox.sau`, `Radio.sau`, `Toggle.sau` |
| 10 | P2 | Slider | §5.2 | No hover, no value feedback, no Page Up/Down | Knob grows when grabbed, value bubble while moved, Page Up/Down, disabled cross-fade | `controls/Slider.sau` |
| 11 | P1 | Overlays | §13 focus | Closing an overlay left the keyboard focus nowhere | Focus handed back to what opened it | `overlays/Manager.sau` |
| 12 | P1 | Glass | §3 | Each overlay built its own blur and tint | `Glass`: one recipe in steps (transient, modal, chrome, label) | `painting/Backdrop.sau` |
| 13 | P0 | Menus | §13 keyboard | Menus could not be used from the keyboard | Arrows, Home, End, Return, Space; opening upward when there is no room below; lit row in the accent | `overlays/Menu.sau` |
| 14 | P2 | Picker | §5.2 | No hover, press or disabled states | Hover, press, disabled fade, focus colour; opens on Up/Down | `controls/Picker.sau` |
| 15 | P1 | Dialogs | §10 | Off-token corners, could be wider than a phone, focus not returned | Modal glass step, extra-large corners, at most the screen width less 32, focus returned | `overlays/Dialog.sau` |
| 16 | P1 | Toasts | §11 | Stacked without limit, no pause under the pointer | Four seconds, one at a time, wait under the pointer, close when clicked, on glass | `overlays/Toast.sau` |
| 17 | P1 | Tooltips | §11 | Off-token radius and type | Label step of the glass, `Radius.xs`, Callout | `overlays/Tooltip.sau` |
| 18 | P2 | Tabs | §8 | Selection jumped between tabs | One underline that slides and fits each tab, in the focus colour with the keyboard on it; 28/44 pt tabs | `controls/Tabs.sau` |
| 19 | P1 | TextField | §9.3 | No error state, no hover, no disabled fade | Error under the field in the danger colour with a line kept for it; hover; disabled fade; focus colour; control radius; 28/44 pt | `text/TextField.sau` |
| 20 | P1 | TextEditor | §9.3 | As the text field | Same state treatment | `text/TextEditor.sau` |
| 21 | P2 | IconButton | §5.2 | No hover or press feedback, small target | Eased hover, press and focus, faint fill, 28/44 pt | `painting/Icon.sau` |
| 22 | P1 | Table | §9.2 | Numeric columns left-aligned, no gutter, row hover not full width, sort order not read out | Numeric columns right-aligned, gutter, full-row hover, sort order in semantics, semibold headings | `data/Table.sau` |
| 23 | P2 | ScrollView | §4 | Content ran into bars at its ends | `edgeColor` fade where more is hidden | `scrolling/ScrollView.sau` |
| 24 | P1 | Dividers, Toolbar | §2 | Off-token colour and spacing | Separator colour; toolbar spacing on the grid | `shell/Shell.sau` |
| 25 | P2 | Loaders | §16 | Spinners flashed for short waits | 0.4 s before a loader shows; a loading button keeps its label until then | `controls/Progress.sau`, `controls/Button.sau` |
| 26 | P1 | DateField | §10 | Calendar not a popover, small days by touch, focus lost | Calendar on glass, extra-large corners, upward when needed, 44 pt days by touch, focus returned; field styled as a pop-up button | `controls/DateField.sau` |
| 27 | P1 | ColorWell | §10 | Popover off-token, focus lost | Glass, extra-large corners, upward when needed, focus returned | `controls/ColorWell.sau` |
| 28 | P2 | Dialogs | §3 | The window under a dialog was only dimmed | Blurred a little as well, coming in with the dialog; dim only with Reduce transparency or no GPU | `overlays/Dialog.sau` |
| 29 | P2 | Tabs, ScrollView | §8 touch | Tab bars by touch were desktop strips | A glass capsule floating over the pane; `scrollsUnder`; `ScrollView.insets` | `controls/Tabs.sau`, `scrolling/ScrollView.sau` |
| 30 | P2 | Toolbar | §3 | Toolbars were flat | Chrome glass unless given a colour; `Screen.scrollsUnder` | `shell/Shell.sau` |
| 31 | P2 | Contrast | §13 | Increase contrast did not reach translucent colours or glass | `Colors.contrasted`, `flat`; `Glass.covering()` ≥ 0.88 | `core/Color.sau`, `painting/Backdrop.sau` |
| 32 | P1 | Tabs | §8 | Labels sat at the top of the touch capsule with the indicator at the bottom; the desktop bar was missing over its pane | Labels centred in 28/44 pt; the chosen tab a lit pill by touch; the desktop bar shown again | `controls/Tabs.sau` |
| 33 | P2 | Type | §9.2 | No tabular figures | Shine shapes with OpenType features (`Font:setFeatures`); `TextStyle.features`, `tabular()` | `saule-shine/src/font.rs`, `src/objects.rs`; `core/TextStyle.sau` |
| 34 | P2 | Text | §15 | Hebrew and Arabic were drawn left to right in the order typed, Arabic letters unjoined | Bidi ordering and rustybuzz shaping for lines that need them | `saule-shine/src/font.rs` |
| 35 | P2 | Layout | §15 RTL | No mirroring | Layout mirrored in `Element.layout` where the language is written right to left; text, fields, sliders, switches, progress, scroll bars, menus, tooltips and directional icons follow; `KeyEvent.along` for arrows | `framework/Framework.sau`, `core/Locale.sau`, controls, text, overlays |
| 36 | P2 | Accessibility | §13 | No Increase contrast; text sizes stopped short of 200 % | Increase contrast in the WM and every app; text sizes in seven steps to 200 %; Reduce transparency reaches uikit's glass | `saule-wm/api/src/SystemLook.sau`, `WmOptions.sau`, `src/service`, `src/ui/Palette.sau` |
| 37 | P1 | Settings | §13 | Accessibility settings scattered in Appearance | An Accessibility pane: Increase contrast, Reduce transparency, Text size (stepped slider), Reduce motion | `settings/src/panes/AccessibilityPane.sau`, `AppearancePane.sau` |
| 38 | P2 | Settings | §15 | No language choice | A Language row in Language & Region; told to apps as `SAULE_LANGUAGE` | `settings/src/panes/RegionPane.sau`; `saule-wm` options, `Clock`, `Launcher` |

| 39 | P1 | Window manager | §3 | Sidebars and Terminal could not show the desktop behind their windows | An app names regions of its window as glass (`Window.setGlass`); the compositor keeps those windows' alpha and the WM draws the blurred desktop under each region; uikit's `WindowGlass` names its own rect | `saule-shine/src/window.rs`, compositor; `saule-uikit/src/shell/WindowGlass.sau`, `app/Runtime.sau`; `saule-wm/src/ui/ClientView.sau`, `wm/Session.sau` |
| 40 | P2 | Terminal | §3 | Background always opaque | Background opacity setting, 85 % by default, on glass below 100 % | `terminal/src/views/TerminalView.sau`, `Type.sau`, settings sheet |
| 41 | P2 | Files, Settings | §3 | Sidebars flat | Sidebars on window glass in the look's sidebar colour (not when Settings is stacked) | `files/src/views/PlaceList.sau`, `settings/src/views/Sidebar.sau` |
| 42 | P2 | App switcher | §3 | Alt-Tab tiles drawn flat on the panel | Each tile a card on the glass, the chosen one lit | `saule-wm/src/ui/Switcher.sau` |
| 43 | P1 | Shell | §15 RTL | The shell kept left-to-right in every language | Mirrored at once: menu bar from the right, Dock reversed, window buttons at the right with close outermost, title-bar reach told by physical side; uikit `View.keepsDirection` and `LeftToRight` for what must not mirror | `saule-uikit/src/framework/Framework.sau`, `layout/Direction.sau`, `shell/TitleStrip.sau`; `saule-wm/src/ui` |
| 44 | P1 | Look | §3 | The look's glass did not reach uikit | `glass BLUR COVER` in the look file sets `Glass.blur` and `Glass.cover`; Reduce transparency follows under Slate and Retro | `saule-wm/api/src/SystemLook.sau`, `src/service/SettingsService.sau` |
| 45 | P0 | Shell | §13 screen reader | Shell views had no roles, labels or states | Menu bar, menus and their items, status items, window buttons, Dock, switcher, launcher rows, notices, dialogs, Mission Control, home tiles and screenshot tools say what they are, their value and state (expanded, selected, checked, disabled); menus are modal | `saule-wm/src/ui` |
| 46 | P0 | Shell | §13 keyboard | The menu bar, its menus and the Dock worked by pointer only | Up, Down, Return, Space and Escape in every shell menu; Left and Right go along the menu bar, system and app menus alike; Control-F2 opens the menu bar, Control-F3 lights the Dock with a focus ring (Left and Right along it, Return opens, Up its menu) | `saule-wm/src/ui/MenuKeys.sau`, `DockKeys.sau`, `SystemMenu.sau`, `Desktop.sau`, `wm/Keymap.sau` |
| 47 | P1 | Motion | §12 | The shell's lengths were its own literals, outside Reduce motion's pace | Every named length on a `Durations` kind through `MotionPrefs.time`; hand-worked approaches through `MotionPrefs.rate`; going away at `Durations.away` | `saule-uikit/src/animation/Animation.sau`; `saule-wm/src/ui`, `wm/Session.sau` |
| 48 | P2 | Phone | §4 form factors | No phone shell: a small touch screen ran the tablet's | A touch screen under 500 pt across, or `SAULE_FORM=phone`: apps full screen, no Split View or Slide Over, Dock on the home screen only, compact status bar, switcher one row of large cards; `DeviceForm.phone` for apps | `saule-wm/src/wm/System.sau`, `Session.sau`, `src/ui`; `api/src/DeviceForm.sau` |
| 49 | P2 | Title bar | §13 | Each window button was read twice: an unsized copy sat in the buttons' row | The plain button made only where Slate and Retro use it | `saule-wm/src/ui/TitleBar.sau` |
| 50 | P1 | Tables | §9.2 | Figures in numeric columns were proportional, so they did not line up | `TabularFigures(view)`: text inside it has equal-width figures, inherited at mount; Table wraps its numeric columns' cells in it | `saule-uikit/src/painting/Paint.sau`, `framework/Framework.sau`, `data/Table.sau` |
| 51 | P1 | uikit controls | §13 screen reader | BarButton, Segmented, its segments, SourceRow and Group headings had no roles | Button (selected when on, disabled), radio group with its name and radio buttons, list item (selected), heading level 2; list items and column headers read whole | `saule-uikit/src/controls`, `framework/Accessibility.sau` |
| 52 | P1 | Phone | §4 form factors | Apps with a sidebar had no layout for a phone | `NavigationStack(root:, top:)`: one screen at a time, the next sliding in from the side reading goes towards (a fade with Reduce motion); Files, Settings and Disk Utility use it | `saule-uikit/src/shell/Navigation.sau` |
| 53 | P1 | 200 % text | §13 | Bars, rows and controls kept their heights as the text doubled; bar icons stayed small; segmented choices ran off a phone | `Sizes.*` × `Sizes.grown()`; BarButton icons grow with the text; Segmented's padding gives way to half | `saule-uikit/src/core/Tokens.sau`, `controls/BarButton.sau`, `controls/Segmented.sau` |
| 54 | P2 | Forms | §9.1 field labels | A Row's label was not tied to its control; no row leading on to more | The label names the control; `Row.beside` and `Row.link` (value and chevron) | `saule-uikit/src/controls/Row.sau` |
| 55 | P2 | Builder blocks | §13 | Views made in a builder block and handed to `TabularFigures`, `NavigationStack`, `WindowGlass` or `LeftToRight` were shown twice | They claim their children | `saule-uikit/src/painting/Paint.sau`, `shell/Navigation.sau`, `shell/WindowGlass.sau`, `layout/Direction.sau` |
| 56 | P1 | Files | §13, §15, §4 | Sidebar, headings, column headers and rows unnamed; path-bar chevrons kept their direction in right to left; cramped at 200 %; no phone layout | Named list, headings, sortable column headers and rows; chevrons mirrored; sizes from tokens, grown; phone: places, then the folder pushed over them | `files/src/views` |
| 57 | P1 | Settings | §13, §4, §2 | The page title appeared twice; links and back rows unnamed; literal type sizes; cramped at 200 %; no phone layout | The strip names the page; links are `Row.link`; back rows are buttons; type from `TextRole`; sizes grown; narrow windows and phones on a `NavigationStack` | `settings/src/views` |
| 58 | P0 | Terminal | §13 screen reader, §9.1 | The screen was not in the accessibility tree; the settings card was hand-drawn, its controls unnamed | The screen read as a text area; settings on uikit's `Sheet` with rows, a named size control and Done as the main action | `terminal/src/views/TerminalCanvas.sau`, `TerminalView.sau` |
| 59 | P1 | Web | §3 toolbar, §13, §4 | A stand-in strip over Web's own bar; picture buttons unnamed; literal sizes; the address field squeezed on a phone | The bar is the window's strip; every button, the address field, tabs and suggestions named; sizes from tokens; on a phone the field and toolbar run along the foot, as Safari on an iPhone | `web/src/views` |
| 60 | P1 | Editor | §3 toolbar, §13, §9.1 | The document's name shown twice in the strip; the text not in the tree; sheets of hand-made rows | One centred title; the document read as a text area; settings and Find in Files on uikit's rows and buttons with labelled fields, Find as the main action | `editor/src/views` |
| 61 | P1 | Preview | §3 toolbar, §13, §9.1 | Name shown twice; pictures and Markdown not read; Open not prominent | One centred title; pictures and pages read as images, Markdown as headings and text; Open is the main action | `preview/src/views` |
| 62 | P0 | Calendar | §13, §15, §4 | The month was not in the tree; the event sheet's steps were bare signs; the month drew left to right in every language; weekday names overlapped at large text; the month vanished at 200 % in a narrow window | The month reads its name, the day chosen and its events; named steps; the month and arrow keys follow reading direction; names shortened by measure; the day keeps to a third of the window, the month's name under the bar | `calendar/src/views`, `model/Showing.sau` |
| 63 | P1 | Task Manager | §13, §9.2 | Column headers, rows and meters unnamed; columns too narrow at 200 % | Sortable column headers, rows read with every column, meters read as one; tabular figures; columns and rows grown | `task-manager/src/views` |
| 64 | P2 | About | §13, §15 | Facts read as loose words; clipped at the foot; overflowed at 200 %; names kept right-aligned in right to left | Each fact read as one; scrolls; a list at large text; names aligned towards the middle either way | `about/src/AboutView.sau` |
| 65 | P1 | App Store | §13, §9.1 | Title shown twice; Get, Open and Delete were not buttons; search and password unlabelled | One title; named buttons and rows; labelled fields | `app-store/src/StoreView.sau` |
| 66 | P0 | Calculator | §13 screen reader | The keys were not buttons: a screen reader read loose signs | Each key a button named by what it does (Divide, Negative, All Clear), the waiting operation as chosen; display and keys keep their size, as a phone's calculator does | `calculator/src/CalculatorView.sau` |
| 67 | P1 | Clock | §13, §4 | Start, Lap, Reset and the timer's lengths unnamed; the choice of view ran off a phone at 200 % | Named buttons, laps and lengths (a radio group); the choice names the window; big figures keep their size, tabular | `clock/src/ClockWindow.sau` |
| 68 | P1 | Disk Utility | §4, §13 | A narrow window opened on an empty page behind a "‹  Disks" text; volumes and the erase sheet unnamed | A `NavigationStack` with Back to Disks; disks, volumes and the sheet named; format a segmented choice, Erase destructive | `disk-utility/src/DiskWindow.sau`, `EraseSheet.sau` |

Found on the way and fixed in the Saule toolchain: `saule install` and
`saule update` wrote a native package over the library running programs
had loaded, which crashed the window manager (saule#111); `saule check`
did not judge imports from dynamic packages, so an import that failed at
run passed the check (saule#113); `saule update` left a project's
`saule.lock` at an old commit once another project had updated the shared
copy (saule#115). A bare variable in a builder block that silently does
nothing is filed for a checker warning (saule#114).

## Animations added
| # | Element | Event | Property | Token used | Curve | Rationale (§12.6 line) |
|---|---|---|---|---|---|---|
| 1 | Button | hover, press, focus | fill, ring | `hover`, `press`, `focus` | `fade` | state change |
| 2 | Button | disabled | opacity | `fast` | `fade` | state change |
| 3 | Checkbox, Radio | press, disabled | fill, opacity | `press`, `fast` | `fade` | state change |
| 4 | Toggle | hover, press | track, knob stretch | `hover`, `press` | `fade`, `move` | state change |
| 5 | Slider | grab | knob size, value bubble | `press` | `fade` | direct manipulation |
| 6 | Slider | disabled | opacity | `fast` | `fade` | state change |
| 7 | Picker, DateField | hover, press, disabled | fill, opacity | `hover`, `press`, `fast` | `fade` | state change |
| 8 | Tabs | selection | underline position and width | `fast` | `move` | selection |
| 9 | Tabs (touch) | selection | lit pill position and width | `fast` | `move` | selection |
| 10 | TextField, TextEditor | hover, error, disabled | border, opacity | `hover`, `fast` | `fade` | state change |
| 11 | IconButton | hover, press, focus | fill | `hover`, `press`, `focus` | `fade` | state change |
| 12 | Table row | hover | fill | `hover` | `fade` | state change |
| 13 | Spinner, indeterminate bar | appear | opacity, after 0.4 s | `fast` | `fade` | loading |
| 14 | Button (loading) | spinner in | label to spinner | `fast` | `fade` | loading |
| 15 | Dialog | open, close | blur of the window under it | `surface` | `enter`, `exit` | entrance and exit |
| 16 | Menus, popovers, toasts | open, close | rise and fade (cross-fade with Reduce motion) | `surface` | `enter`, `exit` | entrance and exit |

## Flagged — needs a human decision
| # | Area | Rule | Observation | Options | Why not auto-fixed |
|---|---|---|---|---|---|
| 1 | systemui | §0.2 tokens, one component per job | systemui had its own Alert, ContextMenu, FocusRing, Group, Row, Segmented, Sheet and Toast beside uikit's | Settled: moved into uikit and systemui removed | — |
| 2 | Apps | §0.2 tokens | Six apps kept their own `Look.sau` palettes | Settled in stage 3: sizes and type on `Sizes` and `TextRole`; the apps' own accents and fills stay | — |
| 3 | Window manager | §15 RTL | The shell (title bar buttons, menu bar, Dock, panels) was not mirrored | Settled in stage 2 (fix 43). Still open: the tablet switcher's Dock keeps its order | Small; with stage 3's touch pass |
| 4 | Language | §15 translation | Choosing Arabic, Hebrew, Persian or Urdu mirrors apps, but their text stays English: nothing is translated | A string catalogue per app with a fallback to English | A translation system is its own project |
| 5 | Text editing | §15 RTL | In a line mixing directions, the caret goes by the logical order measured from the line's own side; pure Latin or pure Hebrew/Arabic lines are exact | Map carets through Shine's shaped clusters | Needs a cluster map from Shine |
| 6 | Apps' own drawing | §15 RTL | Views that paint themselves are mirrored as boxes but draw inside as before | Calendar's month settled in stage 3 (fix 62). Terminal's grid stays left to right, as a terminal's text is; Task Manager's graphs still run left to right | Whether a time graph runs right to left is the owner's call |
| 7 | Tables | §9.2 | Numeric columns' figures were proportional | Settled in stage 3: Table applies `TabularFigures` (fix 50) | — |
| 8 | Fonts | §9.2 | DejaVu Sans already has equal-width digits, so tabular figures change nothing there; Inter (shipped on Saule Linux) gains them | None needed | Informational |
| 9 | Behind-window blur | §3 | Sidebars and Terminal's background could not show the desktop blurred | Settled in stage 2 (fixes 39–41) | — |
| 10 | Saule | tooling | A bare variable in a builder block (the TabView bar) does nothing and nothing warns | Filed as saule#114 | — |
| 11 | 200 % text | §13 | Whether each screen holds at 200 % is per screen | Settled in stage 3: every app captured at 200 % on a desktop and a phone and fixed where it did not hold | — |

## Invariant conflicts
| # | Rule that conflicted | Invariant it would have violated | Options presented |
|---|---|---|---|
| 1 | §3 one shared material | §1.1 glass definitions not touched | Gather overlays' glass into one `Glass` recipe with the WM's 0.55 tint, or leave each overlay's own. Decided: gather, at 0.55 |
| 2 | §13 Increase contrast | §1.1 glass definitions not touched | Glass more opaque (≥ 0.88) while Increase contrast is on, or text-only contrast. Decided: more opaque |
| 3 | §8 selection motion | §1.2 existing animations not modified | Tab underline slides between tabs, or each tab keeps fading its own. Decided: slide |
| 4 | §2 radius scale | §1.1 glass shapes | Menus at 12 pt (`Radius.md`, as before) or at the popover's 22 pt. Decided: 12 pt |
| 5 | §12 one duration per kind | §1.2 existing animations not modified | The shell keeps its own lengths, or moves onto uikit's `Durations` by kind. Decided: by kind |

## Accessibility matrix
Screen reader: the accessibility tree read for each screen. 200 % text:
each screen captured on a desktop and a phone. Reduced transparency and
motion come with uikit's glass and motion and were not tried per app;
keyboard and contrast are still to be checked per screen.

| Screen | Keyboard | Screen reader | 200% text | Reduced transparency | Reduced motion | Contrast failures |
|---|---|---|---|---|---|---|
| uikit controls and overlays | y | y | y | y | y | none known |
| Settings → Accessibility | y | y | not checked | y | y | not checked |
| Settings → Language & Region | y | y | not checked | y | y | not checked |
| Window manager shell | y (menus; Control-F2 menu bar, Control-F3 Dock) | y | not checked | y | y | not checked |
| Files, Settings | not checked | y | y | via uikit | via uikit | not checked |
| Terminal, Web, Editor, Preview | not checked | y | y | via uikit | via uikit | not checked |
| Calendar, Clock, Calculator, App Store, About | not checked | y | y | via uikit | via uikit | not checked |
| Task Manager, Disk Utility | not checked | y (empty states; their lists need Saule Linux) | y | via uikit | via uikit | not checked |

## Tokens created
| Token | Value | Why | Replaced N literals |
|---|---|---|---|
| `Space.*` | 2, 4–48 on a 4 pt grid | §2 spacing | not counted |
| `Radius.*` | 6, 8, 12, 16, 22, 28, full | §2 radii, concentric `inner` | not counted |
| `TextRole.*` | 10–26 pt (34 on touch) | §2 type | not counted |
| `Durations.*`, `Easings.*` | 0.09–0.4 s; Cubic, Quad | §12 motion | not counted |
| `Colors` semantic set | per theme | §2 colour, §13 | not counted |
| `Glass.*` | blur 30, cover 0.55, steps | §3 one material | every overlay's own recipe |
| `Touch.pick` | 28/44 pt | §5 targets | not counted |
| `WidthClass` | 600, 900, 1400 | §4 layout | new |
| `Sizes.*`, `Sizes.grown()` | bar 40/52, foot 24/30, row 28/44, form row 40/48, control 28/44; × the text size past 100 % | §4, §13 200 % text | the apps' own bar, row and threshold sizes |
| `MotionPrefs.rate(seconds)` | 3 / time | §12, hand-worked approaches on a kind | the shell's own rates |
| `MenuRow.inset`, `Table.gutter`, `Dialogs.veil`, `Viewport.edgeDepth`, `Waiting.threshold` | 4, 16, 8, 24, 0.4 s | values used three or more times in their component | their own repeats |

## Remaining debt, ranked
1. To try by hand: pushing and popping the `NavigationStack` in Files, Settings and Disk Utility; Web's foot bar while typing on a phone; sheets opened from menus; Task Manager's and Disk Utility's lists on Saule Linux (the test machine has neither).
2. Keyboard and contrast checked screen by screen (the matrix).
3. Stage 2 leftovers: the tablet switcher's Dock in right-to-left (flag 3); Alt-Tab cards, menu and Dock keys and the phone switcher still to be tried by hand.
4. Task Manager's graphs in right to left (flag 6).
5. Translation (flag 4).
6. Carets in mixed-direction text (flag 5).
