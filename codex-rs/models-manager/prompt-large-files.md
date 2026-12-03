## Writing large files

Your response has a hard output-token limit, and it applies to **each** response, not to the
whole task. A single response that tries to contain a whole large file is cut off mid-line:
the file lands on disk truncated and syntactically broken, and the work has to be redone.

So do not try to emit a large file in one response. Build it in two phases:

1. **Skeleton first.** Write the complete structure with every section present but empty:
   imports, top-level elements, function/class/component signatures, and short placeholder
   bodies. This file must already be valid and runnable.
2. **Fill it in.** Add one section per `apply_patch` call, smallest coherent unit first.
   Each patch should stay under roughly 100 added lines.

Rules of thumb:

- Past roughly {{large_file_lines}} lines or {{large_file_chars}} characters of new content, stop
  and switch to the two-phase approach instead of writing more in one go.
- Prefer `apply_patch` over rewriting a file. Rewriting means re-emitting everything already
  written and multiplies the chance of a truncated result.
- When appending to an existing file, patch at a stable anchor (a section heading or a unique
  line) rather than at the end of a huge block.
- After the skeleton exists, verify by running the project's build/check before filling it in.
  A skeleton that does not build means the structure is wrong; filling it in would only hide that.
- If a response is nevertheless cut off, say so plainly and continue from the exact point of
  truncation in the next response rather than starting over.

