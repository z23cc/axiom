# Semantic session dependencies

`observe_transitive`, `dependents` and `impact` share one graph per validated
draft. The first query runs the namespace resolver's reference pass on the
source ASTs. A declared module and item name identify a single node in
linked item order, even when an import uses an alias or the linker renames
an item. Node indices are private to this analysis. Session responses and
read conflicts use canonical workspace function names.

For example, in `module main`, returning the string `"main"` does not read
`main()`. Comments, module labels, field labels and ordinary local bindings
create no function edges. Calls in contracts, format-string expressions,
function values and references through refinement types still count.
Forward traversal pins editable functions. Reverse traversal reports
callers without pinning them. Both traverse non-function nodes. A type
also links to its `Drop` implementation, so helpers called by an implicit
destructor participate in observations and impact analysis.

The protocol keeps `conservative: true`. Receiver types are unavailable
during namespace resolution, so a method call reaches all impl blocks
declaring that method. Calls through explicit function parameters and
closure literals respect local shadowing. For bindings whose callability
is unknown, the resolver retains the possible same-named function. The graph
does not predict runtime dispatch or model consumers outside the workspace.
Proof and code generation cache keys still use their own conservative
inputs. A cache miss alone does not add an observed function or caller.
