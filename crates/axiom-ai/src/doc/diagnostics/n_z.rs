use super::Entry;

pub(super) const ENTRIES: &[Entry] = &[
    Entry::new(
        "NO_TEXT",
        "An f-string or `Console.print` gets a value without a text, such as an `Option`, an enum, a struct, a vector or a map.",
        "Write the parts of the value, which are numbers, `bool` or `str`. For an `Option` give a default with `.unwrap_or(..)` or use `match`.",
    ),
    Entry::new(
        "OLD_OF_LOCAL",
        "An expression in `old(...)` uses a local that did not exist at function entry.",
        "Refer to an entry parameter or table, or save the local's earlier value separately.",
    ),
    Entry::new(
        "OLD_OUTSIDE_CONTRACT",
        "`old(...)` appears outside a contract clause.",
        "Move the comparison into a contract or save the entry value in a local.",
    ),
    Entry::new(
        "OLD_SHADOW",
        "A contract binding hides a parameter referenced by `old(...)`.",
        "Rename the contract binding so the parameter remains visible.",
    ),
    Entry::new(
        "OPTION_OF_OWNED",
        "`get` or `pop` would put an element in an `Option`, but the element owns memory.",
        "Check that the element is there, and read it with `[]`.",
    ),
    Entry::new(
        "PATTERN_BINDING",
        "A pattern requests an unavailable payload or binds a name inconsistently across alternatives.",
        "Bind the whole variant with `as` or split the alternatives into separate arms.",
    ),
    Entry::new(
        "PATTERN_SHADOW",
        "A pattern binding hides an existing name.",
        "Choose a fresh name and use an `if` guard to compare it with the existing value.",
    ),
    Entry::new(
        "PRIVATE_FIELD_ACCESS",
        "Code outside the defining module reads or initializes a private field.",
        "Use a public accessor or constructor from the defining module.",
    ),
    Entry::new(
        "PRIVATE_SYMBOL_ACCESS",
        "Code refers to a private symbol from another module.",
        "Use a public wrapper or mark the intended export `pub` in its defining module.",
    ),
    Entry::new(
        "PURE_EFFECT_VIOLATION",
        "A pure module declares an external function or a function with effects.",
        "Move the declaration and effectful work to another module and pass in the result.",
    ),
    Entry::new(
        "RECURSIVE_STRUCT",
        "A struct contains itself by value, directly or through other fields.",
        "Replace a field in the cycle with an opaque handle or table key.",
    ),
    Entry::new(
        "RECURSIVE_TYPE_ALIAS",
        "A type alias expands back to itself.",
        "Break the alias cycle by naming a concrete underlying type.",
    ),
    Entry::new(
        "RESERVED_SYMBOL",
        "A declaration conflicts with a reserved name or built-in meaning.",
        "Rename the conflicting declaration and update its references.",
    ),
    Entry::new(
        "RESERVED_TYPE",
        "A struct uses the reserved foreign pointer name `Ptr`.",
        "Rename the struct and its uses, keeping `Ptr` for opaque foreign pointers.",
    ),
    Entry::new(
        "RETURN_OUT_OF_BLOCK",
        "A `return` would leave a block that requires an expression value.",
        "Write the value as the block's final expression.",
    ),
    Entry::new(
        "RETURN_TYPE_MISMATCH",
        "A return or final expression gives a type the enclosing body cannot return.",
        "Match the expected type on every path and use bare `return;` for a `par_for` turn.",
    ),
    Entry::new(
        "ROUTE_FN_INVALID_HANDLER",
        "The third argument to `HttpRouter.route_fn` is an expression or resolves to a local variable.",
        "Pass a top-level handler by name and rename any local that hides it.",
    ),
    Entry::new(
        "ROUTE_FN_SIGNATURE_MISMATCH",
        "The route handler has the wrong parameters or return type.",
        "Use two read parameters and a string result as in `fn handle(param: str, body: str) -> str`.",
    ),
    Entry::new(
        "ROUTE_FN_UNKNOWN_HANDLER",
        "The handler named in `HttpRouter.route_fn` is undefined.",
        "Correct the handler name or define a top-level function with that name.",
    ),
    Entry::new(
        "SHIFT_RANGE",
        "A shift has a constant count that is not from 0 to 63.",
        "Write a count below 64. To shift by a count that can be larger, decide first what the result is then.",
    ),
    Entry::new(
        "SIGN_MISMATCH",
        "A `u64` value is used where the program needs an `i64`, or an `i64` where it needs a `u64`.",
        "Write `I64.from_bits(x)` or `U64.from_bits(x)` to keep the 64 bits, or give the value the right type where it is made.",
    ),
    Entry::new(
        "STATIC_METHOD_ON_INSTANCE",
        "An instance calls a method that takes no `self` parameter.",
        "Call it on the defining type with `Type.method(...)`.",
    ),
    Entry::new(
        "SYNTAX_BOOL_COMPARE",
        "An old spelling: write `b` for `b == true`, and `!b` for `b == false`.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_BOOL_MATCH",
        "An old spelling: write an `if` for a `match` of a `bool`.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_BYTES",
        "An old spelling: write `byte_size` for `bytes`.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_CHANNEL_SIZE",
        "An old spelling: no argument: a `Channel` has no size.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_CLOCK_NAME",
        "An old spelling: write `unix_seconds` for `now`, and `monotonic_ms`, `monotonic_ns` and `monotonic_us` for `now_ms`, `now_ns` and `elapsed_us`.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_COMPOUND_ASSIGN",
        "An old spelling: write `x += y` for `x = x + y`.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_FIELD_INIT",
        "An old spelling: write a field that takes the variable of its name once: `x` for `x: x`.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_FIND_OPT",
        "An old spelling: write `find` for `find_opt`.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_GET_OPT",
        "An old spelling: write `get` for `get_opt`.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_IF_SEMICOLON",
        "An old spelling: no `;` after the block of an `if` statement.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_IMPORT_SEMICOLON",
        "An old spelling: end an `import` with `;`.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_INDEX_SET",
        "An old spelling: write `v[i] = x` for `v.set(i, x)`.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_LIST_NEW",
        "An old spelling: write `[]` for a new `Vec`, with a type on the variable.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_LIST_TYPE",
        "An old spelling: write the type of the elements: `Vec<str>.with_capacity(n)`.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_MAP_NEW",
        "An old spelling: write the key and the value type: `Map<str, u64>.new()`.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_MAP_TYPE",
        "An old spelling: write the key and the value type: `Map<u64, u64>` for `Map`.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_MODULE_SEMICOLON",
        "An old spelling: no `;` after the module name.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_NUMBER",
        "An old spelling: write a number without leading zeros and its prefix in lower case.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_OPTION_PATTERN",
        "An old spelling: write `Some(x)`, `None`, `Ok(x)` and `Err(e)` without the type in a pattern.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_OPTION_VALUE",
        "An old spelling: write `Some(x)`, `None`, `Ok(x)` and `Err(e)` for a value.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_PAYLOAD_PATTERN",
        "An old spelling: show that the pattern ignores a value: `Some(_)` for `Some`.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_PRIV",
        "An old spelling: leave out `priv`. Everything without `pub` is private.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_RANGE_NEW",
        "An old spelling: write `(a..b)` for `Range.new(a, b)`.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_RANGE_PARENS",
        "An old spelling: no parentheses around the range of a `for`.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_REPEATED_CLAUSE",
        "An old spelling: write one clause of a kind, with commas in it.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_TAIL_RETURN",
        "An old spelling: end a function with its value, without `return`.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_TEST_NAME",
        "An old spelling: write the name of a test as a string.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_TEXT_CONCAT",
        "An old spelling: write `f\"{a}{b}\"` for `Str.concat(a, b)`.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_TEXT_EQ",
        "An old spelling: write `a == b` for `Str.eq(a, b)`.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_TEXT_FIND_BYTE",
        "An old spelling: write `s.find_byte(b, from)`, which gives an `Option`.",
        "Change it by hand, or keep `-1` for a byte that is not there with a `match`.",
    ),
    Entry::new(
        "SYNTAX_TEXT_METHOD",
        "An old spelling: call the method of the text.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_TEXT_RANGE",
        "An old spelling: write `s.slice_eq(a, b, t)` or `s.slices_eq(a, b, c, d)` with the ends of the parts, such as `n +% len`, not their lengths.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_TUPLE_FIELD",
        "An old spelling: write `.0` for `._0`.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_TUPLE_TYPE",
        "An old spelling: write `(A, B)` for `Tuple2<A, B>`.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_TUPLE_VALUE",
        "An old spelling: write `(a, b)` for `new Tuple2 { _0: a, _1: b }`.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_TYPE_PARENS",
        "An old spelling: no parentheses around a single type.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_UNIT_RETURN",
        "An old spelling: leave out the result type of a function without a result.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_UNIT_VALUE",
        "An old spelling: no `()` at the end of a function without a result.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_UNIT_VARIANT",
        "An old spelling: write `E.A` for `new E.A {}`.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "SYNTAX_VIEW",
        "An old spelling: no `view()` to read an element.",
        "Apply the quick fix or run `axiom fix --syntax --write`.",
    ),
    Entry::new(
        "TIER_BOUNDARY_VIOLATION",
        "Client code directly calls a server function or accesses a server table.",
        "Put the call or table access inside an explicit `@server { ... }` block.",
    ),
    Entry::new(
        "TIER_SECRET_CROSSING",
        "A server block would return a secret to the client.",
        "Return only non-secret fields or explicitly authorize disclosure with `audit declassify(...)`.",
    ),
    Entry::new(
        "TRAIT_BOUND_MISSING_METHOD",
        "No trait bound on the type parameter provides the requested method.",
        "Add a bound such as `T: Trait` where the trait declares that method.",
    ),
    Entry::new(
        "TRAIT_BOUND_NOT_SATISFIED",
        "A concrete type lacks a trait required by a generic call.",
        "Implement the required trait for that type or pass a type that implements it.",
    ),
    Entry::new(
        "TRAIT_MISSING_METHOD",
        "A trait implementation omits a required method.",
        "Add the missing method to the trait implementation with the declared signature.",
    ),
    Entry::new(
        "TRAIT_SIGNATURE_MISMATCH",
        "An implementation differs from the trait in parameters, return type or allowed effects.",
        "Match the trait's parameter count, modes, types and result, and use only its declared effects.",
    ),
    Entry::new(
        "TRAIT_UNKNOWN_METHOD",
        "A trait implementation includes a method absent from the trait.",
        "Move the extra method to an inherent `impl Type { ... }` block.",
    ),
    Entry::new(
        "TRY_RETURN_MISMATCH",
        "`?` cannot propagate from this context or into the declared return type.",
        "Handle the case locally with `match` or return a compatible `Option` or `Result` with the same error type.",
    ),
    Entry::new(
        "TYPE_MISMATCH",
        "A value has the wrong type or a literal falls outside the expected range.",
        "Use the expected type at the reported expression, converting explicitly or choosing an in-range literal.",
    ),
    Entry::new(
        "UNCHECKED_COLUMN_WRITE",
        "A bulk column write skips a check required by the column type.",
        "Write each row in a loop so each assigned value is checked.",
    ),
    Entry::new(
        "UNDECLARED_EFFECT",
        "The function requires an effect absent from its declaration.",
        "Add the reported effect to the function's `uses { ... }` clause.",
    ),
    Entry::new(
        "UNDECLARED_FAILURE",
        "A function raises or propagates a failure absent from its declaration.",
        "Add the reported failure to the function's `fails { ... }` clause.",
    ),
    Entry::new(
        "UNDEFINED_VAR",
        "An indexed assignment or parallel reduction refers to an undefined variable.",
        "Declare the collection or initialize the reduction accumulator before use.",
    ),
    Entry::new(
        "UNKNOWN_EFFECT",
        "A `uses` clause or handler names an unknown effect.",
        "Correct the effect name or declare the custom effect before using it.",
    ),
    Entry::new(
        "UNKNOWN_EFFECT_OP",
        "A call or handler arm names an operation missing from the effect.",
        "Use an operation declared by the effect or add the missing operation to its declaration.",
    ),
    Entry::new(
        "UNKNOWN_FIELD",
        "A field or column is unavailable on the specified type or table.",
        "Check the receiver or literal type and use a field or column declared on it.",
    ),
    Entry::new(
        "UNKNOWN_FUNCTION",
        "A function name does not resolve to a known function.",
        "Correct the name or bring the function definition into scope.",
    ),
    Entry::new(
        "UNKNOWN_METHOD",
        "The receiver has no method with the given name.",
        "Check the receiver type and call a method defined for that type.",
    ),
    Entry::new(
        "UNKNOWN_MODULE",
        "A qualified name refers to a module that has not been imported.",
        "Add `import module_name;` for the referenced module or correct the qualifier.",
    ),
    Entry::new(
        "UNKNOWN_RECEIVER",
        "The receiver name does not resolve to a known effect or table.",
        "Correct the name before the dot or declare the intended effect or table.",
    ),
    Entry::new(
        "UNKNOWN_STRUCT",
        "A struct literal names an undefined struct.",
        "Use the name of a declared struct or define the struct with the required fields.",
    ),
    Entry::new(
        "UNKNOWN_SYMBOL",
        "A qualified name refers to an item missing from the named module.",
        "Correct the module or item name, or define the item in that module.",
    ),
    Entry::new(
        "UNKNOWN_TABLE",
        "A table access names an undefined table.",
        "Correct the table name or declare the table with the required columns.",
    ),
    Entry::new(
        "UNKNOWN_TRAIT",
        "An implementation names an undefined trait.",
        "Use the declared trait name or bring the trait declaration into scope.",
    ),
    Entry::new(
        "UNKNOWN_TYPE",
        "A signature refers to an unrecognized type.",
        "Correct the type name or declare the missing type or type parameter.",
    ),
    Entry::new(
        "UNKNOWN_TYPESTATE",
        "A variant literal names an undefined typestate.",
        "Correct the typestate name or declare the typestate and its variants.",
    ),
    Entry::new(
        "UNKNOWN_VAR",
        "A variable or function value is missing from the current scope.",
        "Correct the name or introduce the binding before its use in this scope.",
    ),
    Entry::new(
        "UNKNOWN_VARIANT",
        "A literal or pattern names a variant missing from the typestate.",
        "Use a variant declared by the named typestate or correct the typestate qualifier.",
    ),
    Entry::new(
        "UNSUPPORTED_MAP_KEY",
        "The key type is unsupported or the constructor selects a different key type.",
        "Use a constructor matching the key type and choose `u64`, `i64`, `bool`, `str` or `Key<T>` keys.",
    ),
    Entry::new(
        "VIEW_INDEX",
        "A view index must be a read argument that is a `u64` variable or literal.",
        "Store a computed index in a `u64` variable and pass it without `mut` or `take`.",
    ),
];
