# Web

Web, the browser (`../saule-linux-apps/web`), is a uikit app laid out as
Safari on an iPad: tabs above the toolbar, the address field in its
middle, the tab overview as a grid. Its pages are WebKit's, as WPE
WebKit: the same engine and security releases as Safari's, made to be
embedded. Each page's frames are handed to the app as GPU buffers (or
shared memory where there is no chip) and drawn as an image in its
window; touch, keys and text go back the other way.

- The engine is not in the image. `webengine` (`web/`) is the native
  package the app imports, a few hundred kilobytes, and opens the engine
  library the first time a page is wanted. Until it is installed, Web
  says so and waits for it.
- The engine library and WebKit are the package `saule-webkit`, built
  by `scripts/build-wpe.sh all` (WPE WebKit 2.54 from its release
  tarball, in an Ubuntu 26.04 root, so it links the libraries pkg
  installs; a few hours on eight cores). Its dependencies are Ubuntu
  packages, named in `config/packages.list` as well, so an updated
  machine fetches them from the archive.
- Pages run in WebKit's own processes, sandboxed by bubblewrap.
- What is kept, in `~/.local/share/saule/web`: history, favorites, the
  open tabs, and the engine's own data (cookies, storage). Its cache is
  in `~/.cache/saule/web`, downloads in Downloads, with their progress
  shown as they come.
- **Extensions**, as Safari has them, from the aA menu: content blockers
  (an Ad Blocker from EasyList, a Tracker Blocker from EasyPrivacy, and
  blockers for cookie notices and annoyances), user scripts (`.user.js`,
  as Greasy Fork has them) and user styles (`.user.css`, as
  userstyles.world has them). Opening a script's or a style's address
  offers to add it. A blocker's list is converted to WebKit's content
  blocker rules (`web/src/filters.rs`) and compiled by WebKit
  (`web/src/extensions.c`), and fetched again once a week. Compiling the
  largest, EasyList's 62,000 rules, takes about two seconds and 290 MB at
  its peak, once.
