# Writes the vectors of an example in the final form: v[i], v[i] = x and []. Use with sed -E. The
# tests that edit an example do this first, so their edits match before and after its migration.
s/\.view\(\)//g
s/([a-z]+)\.get\(([^()]*)\)/\1[\2]/g
s/([a-z]+)\.get\(([^()]*)\)/\1[\2]/g
s/([a-z]+)\.set\(([^(),]*), (.*)\);/\1[\2] = \3;/
s/let mut ([a-z]+) = Vec\.new\(\);/let mut \1: Vec<u64> = [];/
s/Vec\.new\(\)/[]/
