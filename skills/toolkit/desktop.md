# The browser and the desktop

Use them only when files, the shell, `fetch` or an API cannot do the job.

## `browser` (Eviq's own Chrome)

1. `open` the page; read the Markdown. Controls carry refs: `[#12 button: Sign in]`.
2. Act with the ref: `click` 12, `type` (ref, text, `clear` to replace), `press` Enter.
   Alternatively, list names and roles with `accessibility` and use `click_named` for an exact, unique match.
3. Every action returns the new page; check that it changed the way you expected before the next.
4. Refs change when the page changes. Use refs from the latest page only.
5. `screenshot` when the layout matters (charts, captchas, visual bugs).
6. To sign in, open the sign-in page and call `login`. If no login is saved, ask the user to add one
   with `/chrome`. Never type a password the user pasted into the chat.
7. Stop and ask before anything that spends money, sends messages, publishes, deletes, or accepts
   terms on the user's behalf.

## `computer` (isolated Linux desktop)

1. `open` a permitted app by its alias in the user's `[computer_apps]`. Do not assume the user's desktop,
   files, or already-running applications are available.
2. Use `tree` to inspect the app, then `invoke` an exact name, role and listed operation without moving a pointer.
3. Use `batch` for up to eight actions with a presence or absence check after each step. A failed
   check stops the batch, but does not undo actions already attempted.
4. If needed, use `marks` to show numbered controls. Subsequent captures send only changed pixels;
   `full: true` resets the reference frame. Use `screenshot` for an unmarked view.
