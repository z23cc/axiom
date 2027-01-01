# Checks the numbers that the sources of the bootstrap compiler write by hand:
#   awk -f bootstrap/numbers.awk bootstrap/boot_*.ax
# 1. A number of a token, a node or a type has one registration (98 is every token outside the
#    subset), and the code uses only registered numbers of tokens and nodes.
# 2. A comparison `subject == N` is not dead: no earlier branch of the same `if` chain, and no
#    earlier `if` of the same block that always leaves it, has taken N for this subject.
# Exit 1 with `file:line: message` for each error.

{
    if (FNR == 1) files++
    line = $0
    while (line != "") {
        if (match(line, /^[ \t]+/) || match(line, /^\/\/.*/)) {
            line = substr(line, RLENGTH + 1)
            continue
        }
        if (!match(line, /^"([^"\\]|\\.)*"/) && !match(line, /^[A-Za-z_][A-Za-z_0-9]*/) &&
            !match(line, /^[0-9]+/) && !match(line, /^(==|!=|<=|>=|&&|\|\||->|=>|\+=|-=|\*=|\/=)/))
            RLENGTH = 1
        text = substr(line, 1, RLENGTH)
        line = substr(line, RLENGTH + 1)
        T[++n] = text
        At[n] = FILENAME ":" FNR
        if (text ~ /^[(\[{]$/) open[++level] = n
        if (text ~ /^[)\]}]$/) {
            Pair[n] = open[level]
            Pair[open[level--]] = n
        }
    }
}

function error(i, message) {
    print At[i] ": " message
    errors++
}

function number(i) {
    return T[i] ~ /^[0-9]+$/
}

function name(i) {
    return T[i] ~ /^[A-Za-z_]/
}

function text_of(lo, hi,    s) {
    for (s = ""; lo < hi; lo++) s = s T[lo]
    return s
}

# --- the registrations

function register(what, i, nr) {
    if ((what, nr) in Registered && !(what == "token" && nr == 98))
        error(i, what " number " nr " is also registered at " Registered[what, nr])
    else
        Registered[what, nr] = At[i]
    Count[what]++
}

function registrations(    i) {
    for (i = 1; i <= n; i++) {
        if ((T[i] == "word" || T[i] == "symbol") && T[i + 1] == "(" && number(i + 4)) register("token", i, T[i + 4])
        if (T[i] == "construct" && T[i + 1] == "(" && number(i + 2)) register("node", i, T[i + 2])
        if (T[i] == "Types" && T[i + 2] == "insert" && number(i + 6)) register("type", i, T[i + 6])
        # The types that no single word names.
        if (Fn[i] == "type_name" && T[i] == "ty" && T[i + 1] == "==" && number(i + 2)) register("type", i, T[i + 2])
        # The lexer makes the tokens that have no fixed text. Several forms can make the same one.
        if (T[i] == "add_token" && T[i + 1] == "(" && number(i + 2)) Lexer[T[i + 2]] = i
        # What the prover makes of a node is its kind, or one of a few numbers above all kinds.
        if (Fn[i] == "meaning" && T[i] == "return" && number(i + 1) && T[i + 1] > 1000) register("node", i, T[i + 1])
        # Each word that is not in the table is a name.
        if (Fn[i] == "classify_word" && number(i) && T[i + 1] == "}") Lexer[T[i]] = i
    }
    for (i in Lexer) register("token", Lexer[i], i)
}

# --- the numbers that the code uses

function used(what, i) {
    if (number(i) && !((what, T[i]) in Registered)) error(i, what " number " T[i] " is not registered")
}

# What the expression that ends at token `i` is the number of.
function meaning(i,    open) {
    if (T[i] == "kind" && T[i - 1] == "." && T[i - 2] == "]") {
        open = Pair[i - 2]
        return T[open - 1] == "AstNodes" ? "node" : T[open - 1] == "Tokens" ? "token" : ""
    }
    if (T[i] == ")") return T[Pair[i] - 1] == "peek_k" ? "token" : T[Pair[i] - 1] == "meaning" ? "node" : ""
    return name(i) && T[i - 1] != "." && T[i] in Means ? Means[T[i]] : ""
}

function uses(lo, hi,    i, at, what) {
    split("", Means)
    split("", Made)
    for (i = lo; i < hi; i++)
        if (T[i] == "new_node" && name(i + 2) && T[i + 3] == ",") Made[T[i + 2]] = 1
    for (i = lo; i < hi; i++) {
        if (T[i] == "new_node") used("node", i + 2)
        if (T[i] == "eat" || T[i] == "expect") used("token", i + 2)
        if (T[i] == "let") {
            at = i + (T[i + 1] == "mut" ? 2 : 1)
            bound = T[at]
            delete Means[bound]
            while (T[at] != "=") at++
            while (T[at + 1] != ";" && T[at + 1] !~ /^[={|&+-]/ && at < hi) at = T[at + 1] ~ /^[(\[]$/ ? Pair[at + 1] : at + 1
            if (T[at + 1] == ";") what = meaning(at); else what = ""
            if (what != "") Means[bound] = what
        }
        if (T[i] ~ /^(=|==|!=)$/ && number(i + 1)) {
            what = meaning(i - 1)
            if (what != "") used(what, i + 1)
            # `let mut kind: u64 = N` has the type between the name and the number.
            at = T[i - 2] == ":" ? i - 3 : i - 1
            if (T[i] == "=" && T[at] in Made) used("node", i + 1)
        }
    }
}

# --- dead comparisons. A fact (d, subject, N) says that the subject is not N in block or chain d.

# The code in lo..hi-1 can change each variable that it assigns, and what any other subject reads.
function forget(d, lo, hi,    i, changed) {
    for (i = lo; i < hi; i++) {
        if (T[i] == "let") changed[T[i + 1] == "mut" ? T[i + 2] : T[i + 1]] = 1
        if (T[i] ~ /^(=|\+=|-=|\*=|\/=)$/ && name(i - 1) && T[i - 2] != ".") changed[T[i - 1]] = 1
    }
    forget_in(Fact, d, changed)
    forget_in(Later, d, changed)
}

function forget_in(facts, d, changed,    f, part) {
    for (f in facts) {
        split(f, part, SUBSEP)
        if (part[1] != d) continue
        if (part[2] !~ /^[A-Za-z_0-9]+$/) delete facts[f]
        else if (part[2] in changed) delete facts[f]
    }
}

# Whether lo..hi-1 calls a function that can change what a subject reads.
function calls(lo, hi) {
    for (; lo < hi; lo++) if (name(lo) && T[lo + 1] == "(" && T[lo] !~ /^(peek_k|byte_at|len)$/) return 1
    return 0
}

# A comparison in lo..hi-1 that a fact of `chain` or `block` makes false is an error. With
# `learn`, the branch is taken for each of its alternatives, so each becomes a fact of `chain`.
function condition(lo, hi, block, chain, learn,    i, from, parts, key) {
    while (T[lo] == "(" && Pair[lo] == hi - 1) { lo++; hi-- }
    for (i = from = lo; i <= hi; i++) {
        if (i < hi && T[i] ~ /^[(\[]$/) { i = Pair[i]; continue }
        if (i < hi && T[i] != "||") continue
        if (from > lo || i < hi) condition(from, i, block, chain, learn)
        from = i + 1
        parts++
    }
    if (parts > 1) return
    for (i = from = lo; i <= hi; i++) {
        if (i < hi && T[i] ~ /^[(\[]$/) { i = Pair[i]; continue }
        if (i < hi && T[i] != "&&") continue
        if (from > lo || i < hi) { condition(from, i, block, chain, 0); parts++ }
        from = i + 1
    }
    if (parts > 1) return
    if (calls(lo, hi)) {
        forget(block, lo, lo)
        forget(chain, lo, lo)
        return
    }
    if (T[hi - 2] != "==" || !number(hi - 1)) return
    for (i = lo; i < hi - 2; i++) if (T[i] ~ /^[-+*\/%<>!]$/) return
    Compared++
    key = text_of(lo, hi - 2) SUBSEP T[hi - 1]
    if ((chain, key) in Fact) error(lo, "`" text_of(lo, hi - 2) " == " T[hi - 1] "` is never true, " Fact[chain, key] " has taken it")
    else if ((block, key) in Fact) error(lo, "`" text_of(lo, hi - 2) " == " T[hi - 1] "` is never true, " Fact[block, key] " has taken it")
    else if (learn) Fact[chain, key] = At[lo]
}

function body_of(i) {
    while (T[i] != "{") i = T[i] ~ /^[(\[]$/ ? Pair[i] + 1 : i + 1
    return i
}

# Walks the `if` chain at `i`. Returns the token after it and sets Left if each way through it leaves.
function if_chain(i, block,    chain, from, body, reach, f, part, closed, all) {
    chain = ++Ids
    reach = all = 1
    while (1) {
        from = i
        body = body_of(i)
        if (T[i] == "if") condition(i + 1, body, block, chain, 1)
        else closed = 1
        walk(body + 1, Pair[body])
        if (!Left) {
            reach = all = 0
            forget(block, body, Pair[body])
        }
        # Behind the chain these facts hold only if each branch up to here has left.
        if (reach) for (f in Fact) {
            split(f, part, SUBSEP)
            if (part[1] == chain) Later[block, part[2], part[3]] = Fact[f]
        }
        i = Pair[body] + 1
        if (T[i] != "else") break
        i++
    }
    for (f in Later) {
        split(f, part, SUBSEP)
        if (part[1] == block) { Fact[f] = Later[f]; delete Later[f] }
    }
    drop(chain)
    Left = closed && all
    return i
}

function drop(d,    f, part) {
    for (f in Fact) { split(f, part, SUBSEP); if (part[1] == d) delete Fact[f] }
}

# Walks the statements in lo..hi-1. Sets Left if the last one always leaves the block.
function walk(lo, hi,    block, i, from, left) {
    block = ++Ids
    i = lo
    while (i < hi) {
        from = i
        if (T[i] == "if") {
            i = if_chain(i, block)
            left = Left
            continue
        }
        left = T[i] ~ /^(return|break|continue)$/
        while (i < hi && T[i] != ";") {
            if (T[i] == "if") i = if_chain(i, ++Ids)
            else if (T[i] == "{") {
                walk(i + 1, Pair[i])
                i = Pair[i] + 1
                # The block of a loop or an arena ends its statement.
                if (T[from] ~ /^(while|for|arena|\{)$/ && T[i] !~ /^(invariant|decreases|\{)$/) break
            } else i++
        }
        if (T[i] == ";") i++
        forget(block, from, i)
    }
    drop(block)
    Left = left
}

END {
    for (i = 1; i <= n; i++) {
        if (T[i] != "fn" || !name(i + 1) || T[i + 2] !~ /^[(<]$/) continue
        at = i + 2
        clause = 0
        while (T[at] != ";" && at <= n) {
            if (T[at] ~ /^(uses|requires|ensures|decreases)$/) clause = 1
            if (T[at] == "{") {
                if (!clause) break
                clause = 0
            }
            at = T[at] ~ /^[(\[{]$/ ? Pair[at] + 1 : at + 1
        }
        if (T[at] != "{") continue
        Body[++fns] = at
        for (j = at; j < Pair[at]; j++) Fn[j] = T[i + 1]
        i = Pair[at]
    }
    registrations()
    for (i = 1; i <= fns; i++) {
        uses(Body[i], Pair[Body[i]])
        walk(Body[i] + 1, Pair[Body[i]])
    }
    # A check that has read nothing must not pass.
    if (!fns || !Compared || !Count["token"] || !Count["node"] || !Count["type"] || level) {
        print "numbers.awk: cannot read the sources"
        exit 1
    }
    if (errors) exit 1
    printf "PASS numbers: %d tokens, %d nodes and %d types registered, %d comparisons in %d functions\n", Count["token"], Count["node"], Count["type"], Compared, fns
}
