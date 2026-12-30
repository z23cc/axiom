# Collections

Use `import std_collections;` to load the module. Construct each mutable
collection locally with `let mut`. Its methods update that instance. No
constructor accepts a shared backing map or vector. `std_collections` is a pure
module. Both ordinary and pure callers must own the collection exclusively
when calling a `mut self` method. Do not forward a borrowed collection or
pass the receiver again as an argument. See [pure modules](pure-modules.md).

```axiom
pure module demo
import std_collections;

fn main() -> u64 {
    let mut seen = U64Set.new();
    let mut pending = Deque.new();
    if seen.insert(7) { pending.push_back(7); }
    if seen.insert(7) { pending.push_back(7); }
    let mut heap = MinHeap.new();
    heap.push(pending.pop_front().unwrap_or(0));
    heap.push(3);
    let sorted = [1, 3, 3, 7];
    let key = heap.pop().unwrap_or(0);
    std_collections::binary_search(sorted, key).unwrap_or(99)
}
```

The result is `1`, the first index of `3`. All four collection types start
empty and expose `len() -> u64`.

| Type | Operations |
| --- | --- |
| `U64Set`, `StrSet` | Map-backed sets of `u64` or `str`. `contains(key)` tests membership. `insert(key)` and `remove(key)` return true exactly when membership changes. |
| `Deque` | `push_front(x)` and `push_back(x)` add a `u64`. `pop_front()` and `pop_back()` remove from the named end. For FIFO order, push at the back and pop at the front. The ring doubles when full, giving amortized constant time at both ends. |
| `MinHeap` | `push(x)` adds a `u64`, including duplicates. `peek()` reads the minimum in constant time. `pop()` removes one minimum. Insertion and removal take logarithmic time amortized. |

All pops and `peek()` return `Option<u64>`, with `None` on an empty collection.
Both zero and the maximum unsigned value are valid entries.

`std_collections::binary_search(values: Vec<u64>, key: u64) -> Option<u64>`
reads an ascending, already sorted vector without modifying it. It returns
the first matching zero-based index or `None` in logarithmic time. It does
not check the input order.

Run `axiom check src/stdlib/std_collections.ax --json` to inspect the Tier 1
proof. The loop maintains `lo <= hi <= values.len()` and decreases `hi - lo`.
For every `Some(i)`, the contract guarantees an in-bounds index with
`values[i] == key`. Either `i == 0` or the preceding element is smaller
than the key. On sorted input, this implies a hit is the first occurrence.
The proof leaves the meaning of `None` open. Execution tests cover misses.
