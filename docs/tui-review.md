# TUI performance and desktop alignment

December 26, 2026

The largest improvement came from reusing an unchanged terminal image. In a workspace with 74 sessions and one visible terminal, the median cost of redrawing an unchanged screen fell from 1.59 ms to 0.52–0.83 ms. When every session received output, the median fell from 1.74 ms to 1.05–1.58 ms. The slowest frames varied considerably on this shared Windows machine.

## What changed

| Area | Finding | Change |
| --- | --- | --- |
| Terminal | Even a spinner tick scanned every cell for links and rebuilt the terminal image. | Reuse the last image and link targets until output, scrolling, size, colors or file checks change. Paint the cursor, selection and startup animation separately. |
| Session list | The sidebar, tabs and pane headers collected session data independently. They could disagree after a dismissal. | Share one snapshot per frame, including session order, project counts and attention state. |
| Crowded tabs | Measuring and drawing repeated the layout work. Checking which tabs fit repeatedly added the same widths. | Lay out the strip once. Use cumulative widths to check a range of tabs in constant time. |
| Background output | A busy hidden session could trigger a full redraw on every batch. | Process output immediately. Allow other visible panes up to 33 ms between redraws and offscreen panes up to 250 ms. Input and focused output request an immediate frame. |

The terminal now follows the desktop status cues. Tabs keep the agent icon beside the name and reserve space for a spinner, an idle ring, a check or an amber attention dot. The sidebar counts requests and offers **Dismiss all**. The [browser prompt](browser-control.md) has separate controls to hide the request and to tell the agent you finished.

## Release measurements

Each cell gives the median and 95th percentile in milliseconds. Both runs after the change used the same executable. Only the first run before the change was recorded.

| Sessions | Receiving output | Before | After | After, repeat |
| ---: | ---: | ---: | ---: | ---: |
| 4 | 0 | 0.562 / 0.748 | 0.388 / 0.686 | 0.328 / 0.416 |
| 4 | 4 | 0.569 / 0.837 | 0.552 / 1.085 | 0.462 / 0.555 |
| 74 | 0 | 1.586 / 1.781 | 0.830 / 1.490 | 0.525 / 0.572 |
| 74 | 4 | 1.717 / 1.952 | 1.497 / 2.260 | 1.101 / 1.416 |
| 74 | 74 | 1.743 / 1.907 | 1.584 / 3.036 | 1.054 / 1.270 |

The [benchmark](../crates/bro-tui/src/app/tests.rs) uses Ratatui’s in-memory backend with one visible terminal. It runs 34 frames per case and discards the first three. Each active session receives a one-character update before timing begins. The timer covers Bro’s work after handling events and drawing the frame. It excludes parsing that input, waiting for a redraw and the terminal emulator displaying the result.

```sh
cargo test --locked --release -p bro-tui --bin bro many_session_redraw -- --ignored --nocapture
```

## What still costs time

A change to the visible terminal still triggers a scan of its full viewport. The first run showed a higher 95th percentile in all three cases with output. The repeat showed a lower one. To check whether slow frames improve under sustained load, measure a tiled workspace in a real terminal with several agents streaming output. Include input latency and terminal writes, especially over SSH. If link detection dominates, measure scanning only changed logical lines, including their wrapped rows.
