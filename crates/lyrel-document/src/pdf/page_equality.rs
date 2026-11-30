//! Conservative non-rendering equality for pages in a pair of parsed PDFs.

use std::collections::HashSet;

use hayro::hayro_syntax::object::{Dict, MaybeRef, Object, ObjectIdentifier};
use hayro::hayro_syntax::xref::XRef;

use super::PdfDocument;

/// Compares the visible input of pages. A `false` result is inconclusive:
/// re-encoding, renumbering, and dependency traversal limits can all require
/// raster comparison. Only fully checked dependencies are shared across pages.
pub struct PdfPageEquality<'a> {
    before: &'a PdfDocument,
    after: &'a PdfDocument,
    check: ObjectEquality<'a>,
    can_skip: bool,
}

impl<'a> PdfPageEquality<'a> {
    pub fn new(before: &'a PdfDocument, after: &'a PdfDocument) -> Self {
        let old_xref = before.pdf.xref();
        let new_xref = after.pdf.xref();
        Self {
            before,
            after,
            // Optional-content visibility depends on catalog configuration and
            // object identity beyond the page/resource graph.
            can_skip: !old_xref.has_optional_content_groups()
                && !new_xref.has_optional_content_groups(),
            check: ObjectEquality {
                before: old_xref,
                after: new_xref,
                equal_refs: HashSet::new(),
                objects_left: 64 * 1024,
                bytes_left: 64 * 1024 * 1024,
            },
        }
    }

    pub fn is_unchanged(&mut self, index: usize) -> bool {
        if !self.can_skip || index >= self.before.dims.len().min(self.after.dims.len()) {
            return false;
        }
        let before = &self.before.pdf.pages()[index];
        let after = &self.after.pdf.pages()[index];
        if before.render_dimensions() != after.render_dimensions()
            || before.initial_transform(true) != after.initial_transform(true)
        {
            return false;
        }
        let check = &mut self.check;
        for key in [b"Contents".as_slice(), b"Annots"] {
            let old = before.raw().get_raw(key);
            let new = after.raw().get_raw(key);
            let equal = match (old, new) {
                (Some(old), Some(new)) => check.value(old, new, 0),
                (None, None) => !before.raw().contains_key(key) && !after.raw().contains_key(key),
                _ => false,
            };
            if !equal {
                return false;
            }
        }
        let old = before.resources();
        let new = after.resources();
        [
            (&old.ext_g_states, &new.ext_g_states),
            (&old.fonts, &new.fonts),
            (&old.properties, &new.properties),
            (&old.color_spaces, &new.color_spaces),
            (&old.x_objects, &new.x_objects),
            (&old.patterns, &new.patterns),
            (&old.shadings, &new.shadings),
        ]
        .into_iter()
        .all(|(old, new)| check.dict(old, new, 0))
    }
}

struct ObjectEquality<'a> {
    before: &'a XRef,
    after: &'a XRef,
    equal_refs: HashSet<ObjectIdentifier>,
    objects_left: usize,
    bytes_left: usize,
}

impl<'a> ObjectEquality<'a> {
    fn bytes(&mut self, old: &[u8], new: &[u8]) -> bool {
        if old.len() != new.len() || old.len() > self.bytes_left {
            return false;
        }
        self.bytes_left -= old.len();
        old == new
    }

    fn value(
        &mut self,
        old: MaybeRef<Object<'a>>,
        new: MaybeRef<Object<'a>>,
        depth: usize,
    ) -> bool {
        if self.objects_left == 0 || depth >= 32 {
            return false;
        }
        self.objects_left -= 1;
        match (old, new) {
            (MaybeRef::Ref(old), MaybeRef::Ref(new)) if old == new => {
                let id = old.into();
                if self.equal_refs.contains(&id) {
                    return true;
                }
                let (Some(old), Some(new)) = (self.before.get(id), self.after.get(id)) else {
                    return false;
                };
                if !self.object(old, new, depth + 1) {
                    return false;
                }
                self.equal_refs.insert(id);
                true
            }
            (MaybeRef::NotRef(old), MaybeRef::NotRef(new)) => self.object(old, new, depth + 1),
            _ => false,
        }
    }

    fn object(&mut self, old: Object<'a>, new: Object<'a>, depth: usize) -> bool {
        match (old, new) {
            (Object::Stream(old), Object::Stream(new)) => {
                self.dict(old.dict(), new.dict(), depth)
                    && self.bytes(&old.raw_data(), &new.raw_data())
            }
            (Object::Dict(old), Object::Dict(new)) => self.dict(&old, &new, depth),
            (Object::Array(old), Object::Array(new)) => {
                self.bytes(old.data(), new.data())
                    && old
                        .raw_iter()
                        .zip(new.raw_iter())
                        .all(|(old, new)| self.value(old, new, depth))
            }
            (Object::String(old), Object::String(new)) => self.bytes(old.as_ref(), new.as_ref()),
            (old, new) => old == new,
        }
    }

    fn dict(&mut self, old: &Dict<'a>, new: &Dict<'a>, depth: usize) -> bool {
        self.bytes(old.data(), new.data())
            && old.keys().all(
                |key| match (old.get_raw(key.as_ref()), new.get_raw(key.as_ref())) {
                    (Some(old), Some(new)) => self.value(old, new, depth),
                    _ => false,
                },
            )
    }
}
