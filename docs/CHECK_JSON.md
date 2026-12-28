# `blood check --json`

`blood check --json path/to/main.blood` writes one UTF-8 JSON object and a newline to stdout, without progress, color or timings. The flag can follow the filename. Other commands reject it. Without it, `check` keeps its text output. Exit status is 0 on success (including warnings), 1 on failure. A clean check returns `{"success":true,"diagnostics":[]}`.

Older selfhost compilers silently ignore `--json`. Treat a text banner or empty stdout as a protocol error, not a clean check.

The diagnostic shape follows [Diagnostics §8.1](spec/DIAGNOSTICS.md#81-json-format). Example for `tests/golden/t06_err_type_mismatch.blood`:

```json
{
  "success": false,
  "diagnostics": [{
    "level": "error",
    "code": "E0201",
    "phase": "typecheck",
    "message": "type mismatch",
    "file": "tests/golden/t06_err_type_mismatch.blood",
    "spans": [{
      "file": "tests/golden/t06_err_type_mismatch.blood",
      "byte_start": 163, "byte_end": 167,
      "line_start": 5, "column_start": 18,
      "line_end": 5, "column_end": 22,
      "is_primary": true, "label": null, "suggested_replacement": null
    }],
    "children": [
      {"level": "note", "message": "expected `i32`", "spans": []},
      {"level": "note", "message": "found `bool`", "spans": []},
      {"level": "help", "message": "Use a value of the expected type, or correct the type annotation or signature.", "spans": []}
    ],
    "rendered": "error[E0201]: type mismatch"
  }]
}
```

- `level` is the severity (`error` or `warning`), not the code prefix. Errors precede warnings, preserving the driver's order within each group. Match on `code`, not prose or the `rendered` header. Unnumbered input/parse failures use `E_INPUT`; other unnumbered checks use `E_CHECK`.
- `file` is the diagnostic's own path, including for imports, or `null` without a filename. `spans` is empty without a usable location. Otherwise the primary range is half-open: byte offsets are zero-based, lines and byte columns one-based. Positions follow the checker's offsets; macro expansions have no original-source map.
- `children` contains the compiler's notes and, when known, advisory `help`. A suggestion is not an edit: `suggested_replacement` is `null`.

From the repository root, run `bash tests/check-json/run.sh src/selfhost/build/first_gen` with Bash and `jq` to test the CLI contract.
