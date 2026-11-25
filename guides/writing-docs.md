---
name: writing-docs
description: Write or update documentation, READMEs, guides, changelogs, or API docs.
---
# Writing documentation

Documentation is held to the same standard as code: every statement must be true of the code as
it is now.

1. **Gather facts from the source.** Read the code, CLI help, config structs and tests for every
   feature you describe. Run commands you document and copy real output.
2. **Write for the reader's task.** Start with what it is and the shortest path to using it, then
   reference detail. One idea per paragraph; examples over abstractions.
3. **Be exact.** Real names, flags, paths, defaults and limits. No marketing words, no claims about
   other products, nothing that is planned but not shipped.
4. **Review pass, then a second pass.** Check each claim, path, flag and code block against the
   source (`grep`, `read`, run it). If `task` is available, give the draft to the `review` role with
   the instruction to list every statement that is unverified or wrong; fix and repeat until it
   approves. The `docs` team does this loop for you.
5. **Keep it consistent** with the existing docs' tone, headings and terminology; update every
   place a changed fact appears.
