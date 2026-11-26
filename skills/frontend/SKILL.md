---
name: frontend
description: Build or fix web user interfaces (HTML, CSS, React, Vue, Svelte and others) and check the result in a real browser, across sizes, states and accessibility.
---
# Frontend

1. **Run it.** Start the project's dev server (`npm run dev`, see `package.json`) as a background job
   (`jobs`), and note the URL it prints.
2. **Look at it.** Open the page with `browser` and take a `screenshot` before changing anything, so
   you know what "before" looked like.
3. **Follow the project.** Its components, design tokens, CSS approach and state library. Do not add
   a new UI library for one widget.
4. **Change, then look again.** After each meaningful change, reload in `browser` and compare. Check:
   - narrow (375px) and wide (1440px) layouts;
   - empty, loading, error and long-content states;
   - keyboard: every control reachable with Tab, visible focus, Escape closes dialogs;
   - labels on inputs and buttons, alt text on images, contrast that reads.
5. **Run the checks** the project has: type checking, lint, unit and end-to-end tests.
6. **Report what you saw,** with the screenshot when the change is visual.
