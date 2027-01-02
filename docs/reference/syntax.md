# Syntax and file structure

An Axiom source file (`.ax`) contains a module header, imports, and declarations, in that order. The header and imports are optional. Put executable statements inside a function or test.

## A complete file

Save this as `peak.ax`. The function keeps the larger of two readings. Its contract says that the result is at least as large as each input and is one of the two inputs.

```axiom
module peak

fn higher(a: u64, b: u64) -> u64
    ensures |r| { r >= a, r >= b, r == a || r == b }
{
    if a > b { a } else { b }
}

test "equal readings" {
    assert_eq(higher(7, 7), 7);
}

fn main() -> u64 {
    let previous = 1_000;
    higher(previous, 0x400) // 0x400 is 1024 in decimal.
}
```

With `axiom` and Z3 on your path, run these commands in the same directory.

```sh
axiom check peak.ax --json
axiom build peak.ax -o peak
axiom run peak.ax
axiom test peak.ax
```

Expect a proven contract for `higher`, a build output named `peak`, a run result of `=> 1024`, and one passing test.

## Headers and declarations

- **Module.** Keep the name on the same line as `module`, with no trailing semicolon. Without a header the parser uses `main` as the module name. The function named `main` is the program entry point even when the module has a different name.
- **Imports.** Place all imports before the first declaration. Use `::` between path segments, `as` for an alias, and end each import with `;`, as in `import util as u;`. See [Modules](modules.md) for name resolution and visibility.
- **Functions.** After `fn` and the name, list comma-separated `name: Type` parameters in parentheses. Write the return type after `->`. Place [contract clauses](contracts.md) between the signature and the body. In the example, `r` names the result within `ensures`.
- **Data and behavior.** Use `struct` for named fields, `enum` for variants, and `type` for a type alias. A `trait` declares shared behavior and an `impl` supplies methods. See [Types](types.md). Other top-level forms include `table`, `typestate`, `effect`, and `extern fn`.
- **Tests.** Follow `test` with an identifier or a quoted name, then a block. The test above checks a tie, while `main` exercises unequal readings.

Inside a block, end a `let` binding with `;`. Use `let mut` for a binding you intend to reassign. Leave the semicolon off the [final expression](expressions.md) to give the block its value. In `main`, that expression is the call to `higher`.

## Names, whitespace, and comments

Identifiers are case-sensitive. Start with an ASCII letter or underscore, then use ASCII letters, digits, or underscores. For example, `peak_2` and `Peak_2` are distinct. A lone `_` is a separate token. Keywords such as `fn`, `let`, and `match` cannot serve as identifiers. Some words have meaning only in context, such as `as` in an import.

Spaces, tabs, carriage returns, and line feeds separate tokens. Keep multi-character tokens such as `->`, `::`, and `>=` together. Braces delimit blocks, so indentation is for readability.

A line comment starts with `//` and runs to LF, CRLF, or the end of the file. A block comment starts with `/*` and ends at the first `*/`, even across lines. Block comments do not nest.

## Literals

- **Integers.** Decimal `42`, hexadecimal `0x2A`, octal `0o52`, and binary `0b101010` denote the same value. Uppercase prefixes work too. Put underscores only between digits, as in `0b1010_1010`. The lexer rejects `0x_FF`, `1__0`, and `10_`.
- **Floats.** Write decimal digits on both sides of the point, as in `0.5` or `12.75`. The lexer accepts finite values and does not read exponent notation as part of a number.
- **Booleans.** Use lowercase `true` and `false`.
- **Bytes.** Prefix an ASCII character or escape with `b`, as in `b'a'`, `b'\n'`, `b'\t'`, `b'\r'`, `b'\0'`, `b'\\'`, `b'\''`, `b'\"'`, or `b'\x7f'`. A byte literal denotes its numeric byte value (`0..=255`) and works in integer expressions, `match` arms, and range patterns such as `b'a'..=b'z'`.
- **Strings.** Enclose text in double quotes. The supported escapes are `\n` (newline), `\t` (tab), `\r` (carriage return), `\"` (double quote), and `\\` (backslash). For example, `"a\tb"` contains a tab.

[Language Reference](README.md) · [All documentation](../README.md)
