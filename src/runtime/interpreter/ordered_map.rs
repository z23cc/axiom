use super::{MapKey, Value};
use std::collections::BTreeMap;

/// A `Map` of a program. Its entries are in the order in which their keys came into the map.
#[derive(Debug, Clone, Default)]
pub struct OrderedMap {
    places: BTreeMap<MapKey, u64>,
    entries: BTreeMap<u64, (MapKey, Value)>,
    next: u64,
    pub(super) key_ty: Option<super::TypeExpr>,
}

impl OrderedMap {
    pub(super) fn clear(&mut self) {
        *self = Self {
            key_ty: self.key_ty.take(),
            ..Self::default()
        };
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, key: &MapKey) -> Option<&Value> {
        let place = self.places.get(key)?;
        self.entries.get(place).map(|(_, value)| value)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&MapKey, &Value)> {
        self.entries.values().map(|(key, value)| (key, value))
    }

    /// A key that is in the map keeps its place.
    pub(super) fn insert(&mut self, key: MapKey, value: Value) {
        let place = *self.places.entry(key.clone()).or_insert_with(|| {
            self.next += 1;
            self.next
        });
        self.entries.insert(place, (key, value));
    }

    pub(super) fn remove(&mut self, key: &MapKey) -> Option<Value> {
        let place = self.places.remove(key)?;
        self.entries.remove(&place).map(|(_, value)| value)
    }
}

impl FromIterator<(MapKey, Value)> for OrderedMap {
    fn from_iter<I: IntoIterator<Item = (MapKey, Value)>>(entries: I) -> Self {
        let mut map = OrderedMap::default();
        for (key, value) in entries {
            map.insert(key, value);
        }
        map
    }
}
