//! Index the two native code logs without copying keys or machine code.
//! Each bucket is a newest-first chain. Only offsets into immutable records
//! survive a reallocation of the byte buffer.
const EMPTY: u32 = u32::MAX;
pub(super) const KEY_LEN: usize = 33;
pub(super) const SUM_LEN: usize = 8;

#[derive(Default)]
pub(super) struct RecordIndex {
    heads: Vec<u32>,
    entries: Vec<(u32, u32)>,
}

fn bucket(key: &[u8], buckets: usize) -> usize {
    // The digest is already uniformly distributed. Include the mode byte.
    let prefix = u32::from_le_bytes(key[..4].try_into().unwrap());
    (prefix ^ u32::from(key[KEY_LEN - 1])) as usize & (buckets - 1)
}

fn length(bytes: &[u8], at: usize) -> usize {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
}

impl RecordIndex {
    pub(super) fn extend(&mut self, bytes: &[u8], mut at: usize) {
        // Roughly one bucket per small function. Larger records just leave
        // more buckets empty. Rebuild links only on geometric growth.
        if bytes.len() < at + 4 || bytes.len() > u32::MAX as usize {
            return;
        }
        let size = (bytes.len() / 128).max(8).next_power_of_two();
        if size > self.heads.len() {
            self.heads = vec![EMPTY; size];
            for (id, (offset, prev)) in self.entries.iter_mut().enumerate() {
                let slot = bucket(&bytes[*offset as usize + 4..], size);
                *prev = std::mem::replace(&mut self.heads[slot], id as u32);
            }
        }
        while bytes.len() - at >= 4 {
            let len = length(bytes, at);
            let start = at + 4;
            if len < KEY_LEN + SUM_LEN || len > bytes.len() - start {
                break;
            }
            let slot = bucket(&bytes[start..], size);
            let prev = std::mem::replace(&mut self.heads[slot], self.entries.len() as u32);
            self.entries.push((at as u32, prev));
            at = start + len;
        }
    }

    pub(super) fn find<'a>(&self, bytes: &'a [u8], key: &[u8; KEY_LEN]) -> Option<&'a [u8]> {
        if self.heads.is_empty() {
            return None;
        }
        let mut id = self.heads[bucket(key, self.heads.len())];
        while id != EMPTY {
            let (at, prev) = self.entries[id as usize];
            let start = at as usize + 4;
            let code = start + KEY_LEN;
            if bytes[start..code] == *key {
                return Some(&bytes[code..start + length(bytes, at as usize)]);
            }
            id = prev;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn collisions_growth_and_torn_tail_preserve_the_newest_complete_record() {
        let mut bytes = vec![];
        let mut index = RecordIndex::default();
        let key = |id: u8| {
            let mut k = [0; KEY_LEN];
            k[16] = id;
            k
        };
        for n in 0..100u8 {
            let at = bytes.len();
            bytes.extend_from_slice(&((KEY_LEN + SUM_LEN) as u32).to_le_bytes());
            bytes.extend_from_slice(&key(n % 64));
            bytes.extend_from_slice(&[n; SUM_LEN]);
            index.extend(&bytes, at);
        }
        let at = bytes.len();
        bytes.extend_from_within(0..4 + KEY_LEN);
        index.extend(&bytes, at);
        for n in 36..100u8 {
            assert_eq!(
                index.find(&bytes, &key(n % 64)),
                Some([n; SUM_LEN].as_slice())
            );
        }
        assert_eq!(index.find(&bytes, &key(100)), None);
    }
}
