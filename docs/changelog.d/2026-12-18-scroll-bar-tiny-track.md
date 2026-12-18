- **The iPhone app no longer closes when a scrolling area is very short** (sc-13335). A scroll bar's track shorter
  than the bar's shortest length (36 points) made its sizing throw mid-layout, and the app crashed. A track that short
  now has no bar, and dragging the bar can't divide by an empty track either.
