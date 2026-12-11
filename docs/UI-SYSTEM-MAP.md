# UI System Map

The map `UI-SPEC.md` §0.4 asks for: where Saule Linux's design system is
defined, which components and screens exist, and which variants and form
factors they are drawn for. Values found here are the spec for their
property; the spec's own defaults fill only the gaps.

Repositories: `saule-uikit` (the toolkit every app and the window manager
draws with), `saule-shine` (graphics, text and blur), `saule-wm` (window
manager, its shell, and `api` shared with apps), and
`saule-linux-apps` (the apps).

## Token sources

| Kind | Where | What |
|---|---|---|
| Spacing | `saule-uikit/src/core/Tokens.sau` `Space` | `hair` 2, `s1` 4, `s2` 8, `s3` 12, `s4` 16, `s5` 20, `s6` 24, `s8` 32, `s10` 40, `s12` 48 |
| Radius | `Tokens.sau` `Radius` | `xs` 6, `sm` 8, `md` 12, `lg` 16, `xl` 22, `xxl` 28, `full`; `inner(outer, padding)` for concentric corners, `fits` to clamp. Through `Colors.corner`, which follows the theme's corner style |
| Type | `Tokens.sau` `TextRole` | Display, Title1–3, Headline, Body, Callout, Subheadline, Footnote, Caption1–2, each with `size()` (13 pt Body on desktop) and `weight()`; `Touch.text()` scales by 1.2 on touch |
| Type rendering | `saule-uikit/src/core/TextStyle.sau` | weights from the family's own files (`weighted`), OpenType `features` and `tabular()`, `rightToLeft`, `caretX`, `indexAt` |
| Colour | `saule-uikit/src/core/Color.sau` `Colors` | text, secondary, tertiary, disabled text; text on accent (`onFill`); separator; accent and its states; focus ring; status inks (`ink`); selection; WCAG helpers (`contrast`, `contrasted`, `flat`); `highContrast` and `raiseContrast` |
| Theme | `saule-uikit/src/core/ThemeData.sau`, `Theme.sau` | per-app theme (primary, border, surfaces), handed down the tree |
| Motion durations | `Tokens.sau` `Durations` | `press` 0.09, `focus` 0.12, `hover` 0.14, `fast` 0.18, `track` 0.18, `surface` 0.16, `base` 0.25, `slow` 0.4; `away()` for exits |
| Motion curves | `Tokens.sau` `Easings` | `enter` OutCubic, `exit` InCubic, `move` InOutCubic, `fade` OutQuad |
| Touch sizes | `saule-uikit/src/core/Geometry.sau` `Touch` | `pick(desktop, touch)`: 28/44 pt targets; `on()`, `phone()`, `textScale` |
| Width classes | `Tokens.sau` `WidthClass`, `widthClass(width)` | Compact < 600, Medium < 900, Expanded < 1400, Large; `margin()`, `readable(width)` |
| Heights | `Tokens.sau` `Sizes` | `bar`, `foot`, `row`, `sidebarRow`, `formRow`, `control`, `margin`; each × `grown()`, the text size chosen past 100 %, so bars and rows still hold their text at 200 % |
| System look (WM) | `saule-wm/api/src/SystemLook.sau` | light/dark, accent, text size steps (90–200 %), increase contrast, reduce transparency; written to the look file every app reads |
| WM palette | `saule-wm/src/ui/Palette.sau` | the shell's own colours, glass tints (launcher 0.55, Dock 0.22), radius 8, padding 12, gap 4 |
| Per-app looks | `Look.sau` in calendar, editor, files, preview, task-manager, web | the app's own accents and fills only; sizes from `Sizes` and type from `TextRole`, recomputed as the look changes (`fit`) |

## Glass material

| Where | What |
|---|---|
| `saule-shine` blur (`Blur`, `Graphics` backdrop) | the blur itself: GPU only; `Blur.ready()` is false while drawing on the processor |
| `saule-uikit/src/painting/Backdrop.sau` `Backdrop` | a blurred, saturated, tinted copy of what is behind a view, with a border; `Backdrop.reduced` draws the same shape solid |
| `Backdrop.sau` `Glass` | the one recipe for an app's floating surfaces: `blur` 30, `saturation` 1, `cover` 0.55 (the WM's tint), steps `transient()` (menus, popovers), `modal()` (dialogs, cover + 0.1), `chrome()` (toolbars, tab capsules), `label` / `labelBlur` 18 / `labelSaturation` 1.4 (tooltips), `covering()` ≥ 0.88 with Increase contrast, `surface(child, radius)` |
| `saule-uikit/src/overlays/Dialog.sau` `Dialogs.veil` | 8 pt blur of the window under a dialog, with the dim |
| `saule-wm/src/ui/Palette.sau` | the shell's glass: launcher, Dock, panels, switcher |
| `saule-uikit/src/shell/WindowGlass.sau` `WindowGlass` | a region of an app's window that shows the desktop behind it, blurred: cleared, covered in its colour at `Glass.covering()` (or its own `cover`), and named to the compositor through `Window.setGlass`; solid with Reduce transparency or without the unified title bar |
| `saule-wm` compositor and `ClientView` | keeps a glass window's alpha and draws `Blur` of the desktop under each named region (`Palette.windowGlass`) |
| Look file `glass BLUR COVER` | `SystemLook.useGlass` sets uikit's `Glass.blur` and `Glass.cover` in every app and the WM |

## Motion library

| Where | What |
|---|---|
| `saule-uikit/src/animation/Animation.sau` | `AnimationController`, `motionOn(bag, name, on, duration, easing)`, `MotionPrefs` (`reduced`, `pace`, `crossFade` 0.15) |
| `saule-uikit/src/core/Tween.sau` | `EasingTypes`, `Tracker` / `trackerIn` (values that ease to a target, such as the tab underline) |
| `saule-uikit/src/overlays/Barrier.sau` `OverlayMotion` | rise-and-fade in and out for menus, popovers, dialogs |
| `saule-uikit/src/controls/Progress.sau` `Waiting` | 0.4 s before a loader shows |
| `saule-wm/src/ui` | `Glide`, `Pull`, `Fling`, `Transition`, `WindowMotion`, `SpaceSlide`, `DockBounce`, `Turning`, `Swipe`: the shell's own motion |
| `MotionPrefs.time(seconds)`, `rate(seconds)` | every length through Reduce motion and the pace; `rate` for hand-worked approaches (the WM's glides) on a duration kind |

## Component inventory (uikit)

What uses each: the window manager (WM) and the apps.

| Component | File | Used by |
|---|---|---|
| Button | `controls/Button.sau` | calendar, editor, preview, settings |
| Checkbox, CheckMark | `controls/Checkbox.sau` | uikit only |
| Radio, RadioDot | `controls/Radio.sau` | uikit only |
| Toggle, ToggleTrack | `controls/Toggle.sau` | WM, calendar, editor, settings |
| Slider, SliderTrack | `controls/Slider.sau` | WM, settings |
| Picker | `controls/Picker.sau` | settings, terminal |
| DateField, CalendarCard | `controls/DateField.sau` | settings |
| ColorWell, ColorPicker | `controls/ColorWell.sau`, `ColorPicker.sau` | settings |
| ProgressView, ProgressTrack, Spinner | `controls/Progress.sau` | settings |
| TabBar, TabView, TabTrack | `controls/Tabs.sau` | uikit only |
| TableView | `data/Table.sau` | uikit only (numeric columns in `TabularFigures`) |
| Grid | `data/Grid.sau` | uikit only |
| HStack, VStack, Spacer, FlowStack | `layout/Stacks.sau` | everything |
| ZStack, Positioned | `layout/ZStack.sau` | WM, most apps |
| Box, Text | `painting/Paint.sau` | everything |
| TabularFigures | `painting/Paint.sau` | calculator, calendar, clock, editor, task-manager, terminal; uikit's Table |
| Icon, IconButton | `painting/Icon.sau` | WM, files, settings, web |
| Image | `painting/Image.sau` | preview |
| Shortcut, KeyCap | `painting/Shortcut.sau` | WM, settings |
| ScrollView, List, ScrollBar | `scrolling/ScrollView.sau`, `ScrollBar.sau` | most apps |
| LazyList, LazyGrid | `scrolling/Lazy.sau` | files, task-manager |
| TextField | `text/TextField.sau` | WM, app-store, calendar, disk-utility, editor, files, settings, web |
| TextEditor, EditableParagraph | `text/TextEditor.sau` | editor |
| Toolbar, Screen, Divider | `shell/Shell.sau` | calendar, clock, editor, files, preview, settings, task-manager |
| NavigationStack | `shell/Navigation.sau` | disk-utility, files, settings (narrow windows and phones) |
| Menus (`showMenu`), MenuRow | `overlays/Menu.sau` | apps' context and pop-up menus |
| Dialogs | `overlays/Dialog.sau` | apps' sheets and alerts |
| Toasts (`ToastLayer`) | `overlays/Toast.sau` | uikit only |
| Tooltips | `overlays/Tooltip.sau` | every `.help()` |

Taken over from the window manager's former `systemui`:

| Component | File | Used by |
|---|---|---|
| BarButton | `controls/BarButton.sau` | calendar, disk-utility, editor, files, preview |
| EmptyState | `controls/EmptyState.sau` | calendar, disk-utility, files, task-manager |
| FocusRing | `controls/FocusRing.sau` | uikit controls |
| Group, Row | `controls/Group.sau`, `Row.sau` | about, app-store, disk-utility, editor, settings, terminal |
| SearchField | `controls/SearchField.sau` | files, task-manager |
| Segmented | `controls/Segmented.sau` | app-store, clock, disk-utility, editor, files, settings, task-manager |
| SourceRow | `controls/SourceRow.sau` | files, settings |
| Alert, Sheet, ContextMenu | `overlays/Sheet.sau`, `overlays/ContextMenu.sau` | calendar, disk-utility, editor, files, preview, task-manager, terminal, web |
| TitleStrip, StripPlace, StripClaim, StripGrip | `shell/TitleStrip.sau` | toolbars in the unified title bar; Web's own bar claims it |
| WindowGlass | `shell/WindowGlass.sau` | files, settings, terminal |
| LeftToRight | `layout/Direction.sau` | what keeps left-to-right in a mirrored layout |

## Screen inventory

| Where | Screens |
|---|---|
| WM shell (`saule-wm/src/ui`) | menu bar (`StatusBar`, `BarMenus`, `StatusPanel`, `ControlCards`), Dock, launcher (`LauncherView`), Mission Control, app switcher, title bars and window buttons, lock screen, setup assistant, notices, screenshot tools, tablet home, tablet search, tablet panel, slide over, split view, touch keyboard, game pad, About this app, confirm dialog; on a phone, the home screen, app cards and status bar in their phone forms |
| About | `AboutView` |
| App Store | `StoreView` |
| Calculator | `CalculatorView` |
| Calendar | `CalendarWindow`, `MonthView`, `DayPanel`, `EventSheet` |
| Clock | `ClockWindow` |
| Disk Utility | `DiskWindow`, `EraseSheet` |
| Editor | `EditorWindow`, `Page`, `DocumentTabs`, `FindSheet`, `SettingsSheet` |
| Files | `FilesWindow`, `Sidebar`, `FileList`, `FileTiles`, `PathBar`, `PickBar` |
| Preview | `PreviewWindow`, `PictureView`, `MarkdownView` |
| Screenshot | the WM's screenshot tools |
| Settings | `SettingsWindow` and its 23 panes: Wi-Fi, Bluetooth, Network, Sound, Battery, Notifications, Language & Region, General, Displays, Appearance, Accessibility, Desktop & Windows, Wallpaper, Login Password, Keyboard, Mouse, Trackpad, About, Storage, Date & Time, Software Update, Linux Apps, Program Updates; and the Touch Keyboard and Offline pages within them |
| Task Manager | `TaskWindow`, `OverviewPane`, `TaskList`, `Graph` |
| Terminal | `TerminalView`, `TerminalCanvas` |
| Web | `BrowserWindow`, `StartPage`, `TabStrip`, `TabOverview`, `FindBar`, `QuestionSheet`, `PageView` |

## Theme variants

| Variant | How it is chosen | Where it acts |
|---|---|---|
| Light / dark | Settings → Appearance; `SystemLook` | uikit `Colors`, WM `Palette` |
| Increase contrast | Settings → Accessibility; `SystemLook.increaseContrast` | `Colors.raiseContrast` (text, edges), `Glass.covering()` ≥ 0.88, WM `Palette` |
| Reduce transparency | Settings → Accessibility; `Backdrop.reduced` | every `Backdrop` drawn solid in the same shape; dialogs dim without blurring |
| Reduce motion | Settings → Accessibility; `MotionPrefs.reduced` | movement becomes a 0.15 s cross-fade |
| Text size | Settings → Accessibility, seven steps 90–200 % | `Touch.chosenText`, every `TextStyle` |
| Right to left | Settings → Language & Region; `SAULE_LANGUAGE` | uikit `Locale.rightToLeft`: layout mirrored in `Element.layout`, text, controls, icons; the WM's shell at once (menu bar from the right, Dock reversed, window buttons at the right), apps when reopened |
| No GPU | Shine draws on the processor | no blur; glass tint thickened to 0.94 |
| Look glass | the look file's `glass BLUR COVER` | uikit `Glass.blur`, `Glass.cover`; Slate and Retro draw glass solid |

## Form factors

| Form | How it is known | What changes |
|---|---|---|
| Desktop | default | 28 pt targets, 13 pt body text, pointer hover |
| Tablet | `SAULE_FORM=tablet`, `Touch.on()` | 44 pt targets, text × 1.2, tab bars as a floating glass capsule, tablet shell (home, search, slide over, split view) |
| Phone | a touch screen under 500 pt across, or `SAULE_FORM=phone`; `Touch.phone()`, `DeviceForm.phone()` | as tablet, plus a home indicator to keep clear of; the shell as an iPhone's: apps full screen, no Split View or Slide Over, Dock on the home screen only, compact status bar, switcher one row of large cards. Apps with a sidebar (Files, Settings, Disk Utility) show one screen at a time on a `NavigationStack`; Web's address field and toolbar run along the foot, as Safari's on an iPhone |
| Window width | `widthClass(width)` | Compact, Medium, Expanded, Large: margins, readable width, columns |
