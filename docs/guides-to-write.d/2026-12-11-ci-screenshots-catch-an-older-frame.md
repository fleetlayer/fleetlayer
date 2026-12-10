## iPhone screenshot tests on CI save an older frame than the one the test checked

**What it is:** a UI test waits for a screen's own text, finds it, waits for that element's frame to stop moving,
pauses, and takes `XCUIScreen.main.screenshot()`. On a hosted macOS runner the picture sometimes shows the moment
before: the screen it came from, a sheet half-way up, or a first-load frame with a spinner. It never happens on a
laptop. A visual-testing service then shows these as changes, and one approved by mistake becomes the baseline (and
anything built from the baselines, such as a website's screenshots, shows it).

**How it was solved:** stop trusting the accessibility tree as proof of what's drawn. A slow simulator without a GPU
draws behind, and movement an app draws itself (a Compose `graphicsLayer` translation) never shows in accessibility
frames at all. Before each picture, the test takes screenshots 0.3 s apart until two in a row are identical (with an 8 s
cap, for screens with a spinner). It checks the screen's text is still there, relaunches once if it isn't, and fails
the run instead of sending a wrong picture. Two more gotchas: a rejected snapshot on main fails every merge that skips
that suite, so leave a bad one unreviewed instead; and a main branch whose phone suite runs only on phone changes keeps
the last baseline for days, so start one by hand (`workflow_dispatch`) on a branch at main's head when main's own runs
keep being cancelled.

**Where it lives now:** `apps/mobile/iosApp/UITests/ShotsTests.swift` (`still()` and the words check before each
picture). It belongs in a guide on visual testing a phone app in CI.
