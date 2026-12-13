# tree-sitter-go 0.25.0, patched for Go 1.26 `new(expr)`

This is the crates.io release of tree-sitter-go 0.25.0 with one rule changed. The workspace `Cargo.toml` builds
every Go parse in ccc from it through `[patch.crates-io]`.

## Why

Go 1.26 lets the built-in `new` take an expression as well as a type: `new(int32(v))`, `new("s")`, `new(f())`,
`new(T{})`. The released grammar reads only a type as `new`'s first argument, so every file that used the new form
parsed with `ERROR` nodes. `ccc probe go` left each such file uninstrumented, and static extraction read it through
error recovery (bugs/probe-go-skips-silently.md).

## The change

`special_argument_list` in `grammar.js`, used for `new` and `make`:

```diff
     special_argument_list: $ => seq(
       '(',
       optional(seq(
-        $._type,
+        choice($._type, prec.dynamic(-10, $._expression)),
         repeat(seq(',', $._expression)),
         optional(','),
       )),
       ')',
     ),
```

`prec.dynamic(-10, ...)` makes the type reading win wherever an argument reads as both, like `new(T)`, `new(pkg.T)`,
`new(T[int])` or `new(*T)`. Without it, a bare `new(T)` would turn its type into an expression `identifier`. With
it, every argument that parsed before keeps the tree it had.

`src/` is regenerated from the changed `grammar.js` with the CLI the release was generated with:

```sh
npx tree-sitter-cli@0.25.8 generate     # no new conflicts; ABI 15, as released
```

Only `src/parser.c` and `src/grammar.json` differ from the release. `src/node-types.json` and `src/tree_sitter/` are
unchanged.

## Checked against the Go 1.27.1 standard library

6,823 files outside `testdata`, parsed with the released and the patched grammar:

- All 6,816 files the release parsed cleanly keep a byte-identical tree.
- 5 of the 7 files the release could not read now parse cleanly.
- The other 2 use Go 1.27 generic methods, such as `func (r *Rand) N[Int intType](n Int) Int`, which neither grammar
  reads yet.

## Dropping it

Once a tree-sitter-go release reads `new(expr)`, bump `tree-sitter-go` in `[workspace.dependencies]`, then remove
the `[patch.crates-io]` entry and this directory.
