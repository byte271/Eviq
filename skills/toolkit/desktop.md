# The browser and the desktop

Use them only when files, the shell, `fetch` or an API cannot do the job.

## `browser` (Eviq's own Chrome)

1. `open` the page; read the Markdown. Controls carry refs: `[#12 button: Sign in]`.
2. Act with the ref: `click` 12, `type` (ref, text, `clear` to replace), `press` Enter.
3. Every action returns the new page; check that it changed the way you expected before the next.
4. Refs change when the page changes. Use refs from the latest page only.
5. `screenshot` when the layout matters (charts, captchas, visual bugs).
6. To sign in, open the sign-in page and call `login`. If no login is saved, ask the user to add one
   with `/chrome`. Never type a password the user pasted into the chat.
7. Stop and ask before anything that spends money, sends messages, publishes, deletes, or accepts
   terms on the user's behalf.

## `computer` (the user's real desktop)

1. Start with a `screenshot`. Coordinates are pixels in the latest full screenshot.
2. Prefer the keyboard: shortcuts (`ctrl+l`, `cmd+space`, `Tab`) are more reliable than clicks.
3. `zoom` into a region to read small text before clicking near it.
4. After each action, look at the new screenshot. If something unexpected appears (a dialog, a
   permission prompt, a different window), stop and describe it instead of clicking through.
5. `open` an app, file or URL instead of hunting for icons; `wait` for slow apps.
6. Never enter credentials, approve system prompts or change security settings; ask the user.
