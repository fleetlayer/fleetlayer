- **`fleetlayer move` reads and rewrites a plugin's own listener.** Before, it took the first `listen:` line in the
  plugin's block. For pages with a `public:` listener written first, that was the public one, so the move read the
  wrong port and rewrote the public address. It now uses `listen` at the top of the plugin's config (or the AI auth
  hub's `hub: listen:`) and leaves nested listeners alone (sc-12908).
