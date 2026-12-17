# Couch Cue style guide

Use this guide for changes across Couch Cue. Start with the closest existing
screen or module and follow its conventions. Keep unrelated formatting out of
the diff.

## Visual design

- Keep posters prominent in Discover. Use quiet surfaces, subtle borders and
  restrained shadows so titles and artwork are easy to scan. Reuse the existing
  poster fallback when artwork is missing.
- Use the theme variables in [style.css](src/style.css). Light mode pairs warm
  paper with forest green. Dark mode uses forest charcoal. Keep DM Sans and the
  existing system font fallbacks on the web.
- Choose colors by purpose. Pair `--primary-fill` with `--on-primary` for the
  main action. Use `--muted` for supporting text and `--error-text` on
  `--error-bg` for failures. Keep the orange `--focus-ring` visible.
- When adding a color, cover light, explicit dark and system dark modes. Keep
  shared colors aligned with the [desktop theme](desktop/src/theme.rs).
- Match nearby spacing, corner radii and type sizes. Keep settings-specific
  rules in [settings.css](src/settings.css) and shared styles in `src/style.css`.

## Interaction and copy

- Design for a phone held in one hand. At 370px and 700px, check that long
  titles, release names and folder paths leave actions reachable. Allow text
  to wrap and keep controls usable without hover.
- Use native buttons, links and form controls. Give icon buttons accessible
  names. Keep keyboard focus visible, return focus to the opener when a dialog
  closes and respect reduced motion.
- Use sentence case and familiar labels. Keep **Discover**, **Inbox**,
  **Downloads**, **Settings** and **Connect computer** consistent across views.
- Name the action and its consequence. For example, distinguish **Remove from
  Downloads** from **Delete files** when those actions have different effects.
- Distinguish loading, empty results and failures. Give a useful next step
  when one is known. For example, “Couldn’t reach Prowlarr. Check the server
  address in Settings and try again.” Keep credentials and connect codes out
  of errors, logs and test fixtures containing real data.

## Code conventions

- In JSX, use two spaces, single-quoted JavaScript strings and semicolons.
  Use PascalCase for components, camelCase for functions and state, and
  kebab-case for CSS classes. Keep feature state close to the component that
  owns it.
- For searches, cancel obsolete requests and ignore late responses. A previous
  season’s results must never replace the current selection. See
  [ReleasePicker.jsx](src/ReleasePicker.jsx).
- Keep server and download logic in [couch-core](crates/couch-core/), native
  window and tray behavior in [desktop](desktop/), and web views in [src](src/).
  Follow the pinned Rust toolchain and use rustfmt for changed Rust code.
- Edit source files directly. The build generates `dist/` and the executables.
  Keep local settings, download state and secrets out of commits.

## Verification

Choose checks that cover the change. Report what ran and any gaps.

| Change | Checks |
| --- | --- |
| Web UI | Run `npm run build` and relevant Playwright specs, e.g. `npm run test:ui -- tests/ui/dark-mode.spec.js`. |
| Layout or theme | Check narrow phone and desktop widths in both themes. Try keyboard navigation and long or missing content. |
| Rust core or desktop | Run `npm test` for the Rust workspace. |
| Tray or launcher | Run `npm run test:tray` and check the affected Windows interaction. |
| Documentation | Verify referenced paths, commands and examples against the repository. |
