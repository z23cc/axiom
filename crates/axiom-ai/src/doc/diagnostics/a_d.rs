use super::Entry;

pub(super) const ENTRIES: &[Entry] = &[
    Entry::new(
        "AFFINE_MISSING_TAKE",
        "The parameter takes ownership, but the argument lacks an explicit transfer.",
        "Pass the argument as `take value` and finish using it before the call.",
    ),
    Entry::new(
        "AFFINE_USE_AFTER_MOVE",
        "This operation uses a value whose ownership has already moved.",
        "Move the operation before the transfer or use a fresh value.",
    ),
    Entry::new(
        "AMBIGUOUS_CALL",
        "A local binding hides a function or shares the name of a type used for an associated call.",
        "Rename the local binding and update its uses.",
    ),
    Entry::new(
        "AMBIGUOUS_NAME",
        "A name matches multiple modules' definitions or both a value and a type.",
        "Qualify the definition with its module or rename the value that conflicts with the type.",
    ),
    Entry::new(
        "ARENA_ESCAPE_VIOLATION",
        "A value backed by arena storage can outlive the arena.",
        "Allocate the escaping data outside the arena or extract the needed scalars before leaving it.",
    ),
    Entry::new(
        "ARG_COUNT_MISMATCH",
        "The arguments do not match the expected count or form.",
        "Match the declared parameter list and write a payload-free variant such as `None` without parentheses.",
    ),
    Entry::new(
        "BREAK_OUTSIDE_LOOP",
        "A `break` has no enclosing loop to exit.",
        "Move it into the intended loop or use `return` to exit the function.",
    ),
    Entry::new(
        "BUILTIN_SHADOW",
        "The call resolves to a built-in despite a local binding with the same name.",
        "Rename the local binding and use the new name for calls to it.",
    ),
    Entry::new(
        "BYTE_RANGE",
        "A search for a byte has a value above 255, which is no byte.",
        "Give the value of one byte, such as 44 for a comma.",
    ),
    Entry::new(
        "CALLBACK_EFFECT",
        "The callback's effects or argument and capture modes are unknown or exceed what the caller allows.",
        "Use one closure with permitted effects, read its inputs and captures, and return any updates.",
    ),
    Entry::new(
        "CANNOT_INFER_TYPE",
        "The context does not determine a unique type for a shorthand variant or pattern.",
        "Annotate the value's type or qualify the variant with its concrete type.",
    ),
    Entry::new(
        "CHANGED_IN_FOR",
        "The body of a `for` changes the length of the list that it goes through, or replaces it.",
        "Change the list after the loop, go through a `clone()` of it, or loop over the indices.",
    ),
    Entry::new(
        "CHANGE_OF_COPY",
        "The operation changes a copy, so the original element may stay unchanged.",
        "Read the element into a mutable local, change it, then store it back in the same place.",
    ),
    Entry::new(
        "CIRCULAR_CONDITION",
        "A call condition invokes the function it guards, directly or through other calls.",
        "Break the cycle by moving the check into a helper that does not call the guarded function.",
    ),
    Entry::new(
        "CLOSURE_ASSIGNMENT",
        "A variable holding a closure is being assigned another closure.",
        "Bind the new closure with a separate `let` or branch inside a single closure.",
    ),
    Entry::new(
        "COMPOUND_TARGET_WRITE",
        "The right side of a compound assignment may also modify its target.",
        "Evaluate the right side in a separate `let` binding before the compound assignment.",
    ),
    Entry::new(
        "COMPTIME_IMPURE",
        "A `comptime` expression invokes a side effect.",
        "Move the effect to runtime and keep only pure calculations inside `comptime`.",
    ),
    Entry::new(
        "CONCURRENT_SEND_REQUIRES_TAKE",
        "Sending an owned heap handle over a channel requires an explicit transfer.",
        "Use `ch.send(take value)` and stop using the handle in the sender.",
    ),
    Entry::new(
        "CONCURRENT_SHARED_OWNED_HANDLE",
        "A task can access a borrowed heap handle after its owner frees it.",
        "Copy the needed scalars before starting the task or transfer the handle through a channel with `take`.",
    ),
    Entry::new(
        "COND_NOT_BOOL",
        "A condition has a type other than `bool`.",
        "Use a boolean expression such as an explicit comparison with the expected value.",
    ),
    Entry::new(
        "CONTINUE_OUTSIDE_LOOP",
        "A `continue` has no enclosing loop to advance.",
        "Move it into the intended loop or guard the remaining statements with an `if`.",
    ),
    Entry::new(
        "CONTRACT_EFFECT",
        "A contract performs an effect or changes program state.",
        "Perform the operation in the function body and let the contract inspect the result.",
    ),
    Entry::new(
        "CONTRACT_NOT_BOOL",
        "A contract condition does not evaluate to `bool`.",
        "Rewrite the clause as a predicate that compares the observed value with the required one.",
    ),
    Entry::new(
        "DATA_RACE_CONFLICT",
        "Two branches of a `parallel` block access the same data and at least one writes it.",
        "Give each branch its own data and combine the results after the block.",
    ),
    Entry::new(
        "DATA_RACE_SHARED_MUT",
        "Concurrent operations can access the same variable while one changes it.",
        "Use a separate value per iteration or send updates through a channel to a single writer.",
    ),
    Entry::new(
        "DATA_RACE_SPAWN_SHARED_MUT",
        "A spawned task changes data that other code can access concurrently.",
        "Send updates through a channel and apply them in the owning task.",
    ),
    Entry::new(
        "DATA_RACE_TABLE_ALIAS",
        "Concurrent table accesses can overlap while one writes.",
        "Restrict each iteration to its own row or defer writes until concurrent reads finish.",
    ),
    Entry::new(
        "DISCARDED_COMPARISON",
        "A comparison's boolean result is discarded.",
        "Use the result in a condition or assertion, or write `=` if you intended assignment.",
    ),
    super::DOC_ADDED,
    super::DOC_CHANGED,
    super::DOC_EMPTY_EXAMPLE,
    super::DOC_MISSING,
    super::DOC_NO_EXAMPLE,
    super::DOC_REMOVED,
    super::DOC_UNKNOWN_PARAM,
    Entry::new(
        "DROP_ALIAS",
        "The operation would give an owned resource a second owner or move it out of borrowed storage.",
        "Transfer a standalone owner with `take` or borrow the resource in place.",
    ),
    Entry::new(
        "DROP_IN_VEC",
        "A vector cannot own elements with custom drop behavior.",
        "Keep the resources outside the vector and store their indices instead.",
    ),
    Entry::new(
        "DROP_OVERWRITE",
        "Assignment would overwrite a Drop owner or an owned field in place.",
        "Bind the replacement resource or enclosing value to a fresh name.",
    ),
    Entry::new(
        "DUPLICATE_DEFINITION",
        "A definition uses a name already claimed by another symbol.",
        "Remove the duplicate or rename one definition and update its references.",
    ),
    Entry::new(
        "DUPLICATE_FIELD",
        "A literal supplies the same field more than once.",
        "Keep one initializer for the field and correct any mistyped field names.",
    ),
    Entry::new(
        "DUPLICATE_IMPL",
        "Two implementations provide the same trait for the same target type.",
        "Consolidate the trait methods in one `impl` for that type.",
    ),
    Entry::new(
        "DUPLICATE_METHOD",
        "A method name conflicts with another method, a built-in method, or an enum variant.",
        "Remove the duplicate method or rename it and update its calls.",
    ),
    Entry::new(
        "DUPLICATE_TRAIT_IMPL",
        "The checker found a repeated trait implementation for a type.",
        "Keep a single `impl` block for the trait and target type.",
    ),
];
