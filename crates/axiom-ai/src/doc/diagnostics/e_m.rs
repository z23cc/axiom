use super::Entry;

pub(super) const ENTRIES: &[Entry] = &[
    Entry::new(
        "EFFECT_HANDLER_NON_EXHAUSTIVE",
        "The handler omits operations declared by the effect.",
        "Add a handler arm for each listed operation.",
    ),
    Entry::new(
        "ELEMENT_CONDITION_MISMATCH",
        "The source and destination containers require different element refinements.",
        "Declare the container with the destination type from the start, or populate a new one element by element.",
    ),
    Entry::new(
        "EMPTY_PATTERN",
        "`split` or `replace` looks for an empty text, which is at every place.",
        "Give a text that is not empty.",
    ),
    Entry::new(
        "EMPTY_RANGE_PATTERN",
        "The range pattern matches no values.",
        "Put the smaller endpoint first, or use `..=` to match equal endpoints.",
    ),
    Entry::new(
        "ENDLESS_GENERIC_FN",
        "A recursive call cycle requires ever larger type arguments.",
        "Pass values of the same types around the cycle instead of wrapping them in another type on each call.",
    ),
    Entry::new(
        "ENDLESS_GENERIC_TYPE",
        "A generic type definition repeatedly instantiates itself with larger type arguments.",
        "Pass the type parameters through unchanged or use a fixed concrete type at the reported position.",
    ),
    Entry::new(
        "ENSURES_SHADOW",
        "The result name in `ensures` hides a function parameter.",
        "Rename the result and update its references in the postcondition.",
    ),
    Entry::new(
        "EXPLICIT_DROP",
        "The program calls an automatic destructor directly.",
        "Remove the call and let the owner leave scope where cleanup should run.",
    ),
    Entry::new(
        "F32_VALUE",
        "A variable, parameter, field or result has the type `f32`, but it holds 64 bits.",
        "Write `f64`. `f32` is the type of an element of a `Vec` and of a value of an `extern fn`.",
    ),
    Entry::new(
        "FFI_ABI_MISMATCH",
        "An extern declaration conflicts with another declaration or the required allocator signature.",
        "Match the parameter and return types to the C function in every declaration and use read parameters for `malloc` and `free`.",
    ),
    Entry::new(
        "FFI_ARG_TYPE",
        "An argument has the wrong type for an extern parameter.",
        "Pass a value of the type declared for that parameter, converting it explicitly if needed.",
    ),
    Entry::new(
        "GPU_FN_IMPURE",
        "The kernel passed to `gpu_apply` declares effects.",
        "Move effectful work outside the kernel and remove its `uses` clause.",
    ),
    Entry::new(
        "GPU_FN_REQUIRED",
        "The function passed to `gpu_apply` lacks the GPU tier.",
        "Annotate the kernel with `@gpu` or pass an existing `@gpu` function.",
    ),
    Entry::new(
        "HIDDEN_LIBRARY_ENUM",
        "An `Option` or `Result` of the program has more or other variants or methods than the standard one, which the program also uses.",
        "Give the enum another name, or only the variants and methods of the standard one.",
    ),
    Entry::new(
        "IMMUTABLE_MUTATION",
        "An operation tries to change an immutable value.",
        "Declare the local with `let mut` or make the receiver a mutable parameter.",
    ),
    Entry::new(
        "INFO_FLOW_SECRET_LEAK",
        "A value containing a secret would become publicly observable.",
        "Keep the value private or use `audit declassify(...)` only for an approved disclosure.",
    ),
    Entry::new(
        "INFO_FLOW_TAINTED_SINK",
        "Untrusted data reaches a destination that requires trusted input.",
        "Validate the input and use `sanitize(...)` before passing or storing it.",
    ),
    Entry::new(
        "INVALID_ARGUMENT_MODE",
        "A read-only operation received a `mut` or `take` argument.",
        "Remove the mode keyword from the argument.",
    ),
    Entry::new(
        "INVALID_DROP_IMPL",
        "The type has duplicate or malformed `Drop` implementations, or is not a struct.",
        "Keep one `Drop` implementation on a struct with only `fn drop(self)` and no result.",
    ),
    Entry::new(
        "INVALID_REPR",
        "A struct with `repr` has no fields, or one that it cannot lay out as C does.",
        "Use fields of 64 bits, `bool`, `Ptr` or structs of these, or leave out `#[repr]`.",
    ),
    Entry::new(
        "INVALID_SPEC_VIEW",
        "The call to `view()` is outside a specification or has an invalid receiver.",
        "Use `view()` in a specification on a read-only input, result or local.",
    ),
    Entry::new(
        "KEY_TYPE_MISMATCH",
        "The row key has the wrong type for this table.",
        "Use a key obtained from the table being accessed.",
    ),
    Entry::new(
        "LINEAR_UNCONSUMED_STATE",
        "A linear typestate parameter taken by the function remains unconsumed.",
        "Transition it to the next state or pass it with `take` to a consuming function before returning.",
    ),
    Entry::new(
        "MATCH_NON_EXHAUSTIVE",
        "Some possible values have no matching arm.",
        "Add the missing patterns or finish with an unguarded `_ => ...` arm.",
    ),
    Entry::new(
        "MATCH_OVERLAP",
        "An earlier pattern already covers part of this range.",
        "Trim or split the range to cover only the remaining values.",
    ),
    Entry::new(
        "MATCH_UNREACHABLE",
        "The pattern lies outside the value domain or earlier arms cover all its values.",
        "Remove the arm, correct its bounds or move it before the broader pattern.",
    ),
    Entry::new(
        "MEMO_IMPURE_FN",
        "A memoized function declares effects or accepts a mutable parameter.",
        "Remove `@memo` or make the function pure and return updated values instead of mutating inputs.",
    ),
    Entry::new(
        "MISSING_FIELD",
        "A literal omits a required field.",
        "Add the named field with a value of its declared type.",
    ),
    Entry::new(
        "MISSING_RETURN",
        "A function with a non-unit return type can end without a value.",
        "Supply a final expression or an explicit return of the declared type on every path that reaches the end.",
    ),
    Entry::new(
        "MVS_ALIASING_VIOLATION",
        "Overlapping accesses conflict because one changes or moves a value.",
        "Separate the accesses into statements so the borrow ends before the change or move, or use an independent copy.",
    ),
    Entry::new(
        "MVS_BORROW_ESCAPE_RETURN",
        "A borrowed value would escape its owner or be returned as owned.",
        "Return a newly owned value, take ownership of the input with `take`, or move the owner outside the block.",
    ),
    Entry::new(
        "MVS_IMMUTABLE_BORROW_AS_MUT",
        "An operation could change a value through a read-only borrow.",
        "Make the parameter and its call argument `mut` or change an independent local copy.",
    ),
    Entry::new(
        "MVS_IMMUTABLE_WRITE",
        "An assignment targets an immutable binding or a field behind a read-only borrow.",
        "Declare the binding with `let mut` or pass the enclosing value by `mut`.",
    ),
    Entry::new(
        "MVS_MISSING_MUT",
        "A mutable parameter requires an explicit `mut` argument.",
        "Prefix the corresponding argument with `mut` and ensure its binding is mutable.",
    ),
    Entry::new(
        "MVS_MOVE_FROM_BORROW",
        "An operation tries to take ownership of a borrowed value.",
        "Supply a newly owned value or accept the input with `take` before moving it.",
    ),
];
