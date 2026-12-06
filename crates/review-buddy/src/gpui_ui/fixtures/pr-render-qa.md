## Summary

See #42 for background. The sample UI opens the safety checklist after the `SettingsView` transition.

- The outgoing screen becomes **inactive** immediately.
- Test the transitions on desktop, then check the next steps.
  - On the base revision, the `expect(route).toBe('Backup')` check fails.
  - On the new revision, both checks pass.
    - Keep a **readable nested list** with enough width for inline code and full words.
- [x] Record a synthetic test with `npm test -- path/to/fixture`.

## Before and after

The rows below exercise real table layout with images and normal text.

| Before | After |
| :--: | :--: |
| <img src="https://github.com/demo/synthetic/blob/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/before-01.jpg?raw=true" alt="Before 1" width="150"> <img src="https://github.com/demo/synthetic/blob/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/before-02.jpg?raw=true" alt="Before 2" width="150"> | <img src="https://github.com/demo/synthetic/blob/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/after-01.jpg?raw=true" alt="After 1" width="150"> <img src="https://github.com/demo/synthetic/blob/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/after-02.jpg?raw=true" alt="After 2" width="150"> |

| Check | Base revision | Current revision |
| --- | --- | --- |
| Transition | The new screen replaces the original in one frame. | Both screens are visible during the animation. |
| Test fixture | `Expected: backup`. | The assertion now passes. |

<details>
<summary>Details of the route</summary>

Start with **Settings** and open its backup tab. This content must only appear after expanding the section.

</details>
