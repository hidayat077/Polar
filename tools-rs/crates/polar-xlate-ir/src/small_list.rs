// SPDX-License-Identifier: MIT
//! Compact stack-inline vector (`SmallInlineVec`) with zero `unsafe` code for IR node lists.
//!
//! Stores up to `N` `Copy + Default` elements inline without heap allocation and spills to a
//! boxed `Vec<T>` only when length exceeds `N` so the enum itself stays small in `IrNodeSlot`
//! and `Operand`.

use std::ops::{Deref, DerefMut};

/// Stack-inline small vector backed by `Box<Vec<T>>` on overflow (`N <= 255`).
#[derive(Debug)]
pub enum SmallInlineVec<T, const N: usize> {
    Inline {
        len: u8,
        data: [T; N],
    },
    /// Boxed to keep the enum compact (16 B for N<=2, 24 B for N<=4); allocated only on spill.
    #[allow(clippy::box_collection)]
    Heap(Box<Vec<T>>),
}

impl<T: Copy + Default, const N: usize> Default for SmallInlineVec<T, N> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Copy + Default, const N: usize> SmallInlineVec<T, N> {
    /// Construct an empty inline list without heap allocation.
    #[inline]
    pub fn new() -> Self {
        debug_assert!(N <= u8::MAX as usize);
        Self::Inline {
            len: 0,
            data: [T::default(); N],
        }
    }

    /// Construct a list containing a single element (inline whenever `N >= 1`).
    #[inline]
    pub fn from_one(value: T) -> Self {
        if N >= 1 {
            let mut data = [T::default(); N];
            data[0] = value;
            Self::Inline { len: 1, data }
        } else {
            Self::Heap(Box::new(vec![value]))
        }
    }

    /// Construct a list copied from `slice` (inline whenever `slice.len() <= N`).
    #[inline]
    pub fn from_slice(slice: &[T]) -> Self {
        if slice.len() <= N {
            let mut data = [T::default(); N];
            data[..slice.len()].copy_from_slice(slice);
            Self::Inline {
                len: slice.len() as u8,
                data,
            }
        } else {
            Self::Heap(Box::new(slice.to_vec()))
        }
    }

    /// Construct a list from an owned `Vec<T>`, keeping it inline when `vec.len() <= N`.
    #[inline]
    pub fn from_vec(vec: Vec<T>) -> Self {
        if vec.len() <= N {
            Self::from_slice(&vec)
        } else {
            Self::Heap(Box::new(vec))
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        match self {
            Self::Inline { len, .. } => usize::from(*len),
            Self::Heap(v) => v.len(),
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub fn is_spilled(&self) -> bool {
        matches!(self, Self::Heap(_))
    }

    #[inline]
    pub fn as_slice(&self) -> &[T] {
        match self {
            Self::Inline { len, data } => &data[..usize::from(*len)],
            Self::Heap(v) => v.as_slice(),
        }
    }

    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [T] {
        match self {
            Self::Inline { len, data } => &mut data[..usize::from(*len)],
            Self::Heap(v) => v.as_mut_slice(),
        }
    }

    /// Push one element, spilling to the heap only if `len == N`.
    #[inline]
    pub fn push(&mut self, value: T) {
        match self {
            Self::Inline { len, data } => {
                let idx = usize::from(*len);
                if idx < N {
                    data[idx] = value;
                    *len += 1;
                } else {
                    let mut v = Vec::with_capacity(N.saturating_mul(2).max(4));
                    v.extend_from_slice(&data[..idx]);
                    v.push(value);
                    *self = Self::Heap(Box::new(v));
                }
            }
            Self::Heap(v) => v.push(value),
        }
    }

    /// Pop the last element if non-empty.
    #[inline]
    pub fn pop(&mut self) -> Option<T> {
        match self {
            Self::Inline { len, data } => {
                let cur = usize::from(*len);
                if cur == 0 {
                    None
                } else {
                    *len -= 1;
                    Some(data[cur - 1])
                }
            }
            Self::Heap(v) => v.pop(),
        }
    }

    /// Insert `value` at `index`, preserving order. Panics if `index > self.len()`.
    pub fn insert(&mut self, index: usize, value: T) {
        match self {
            Self::Inline { len, data } => {
                let cur = usize::from(*len);
                assert!(
                    index <= cur,
                    "insertion index {index} out of bounds ({cur})"
                );
                if cur < N {
                    data.copy_within(index..cur, index + 1);
                    data[index] = value;
                    *len += 1;
                } else {
                    let mut v = Vec::with_capacity(N.saturating_mul(2).max(4));
                    v.extend_from_slice(&data[..index]);
                    v.push(value);
                    v.extend_from_slice(&data[index..cur]);
                    *self = Self::Heap(Box::new(v));
                }
            }
            Self::Heap(v) => v.insert(index, value),
        }
    }

    /// Remove and return the element at `index`, preserving order.
    pub fn remove(&mut self, index: usize) -> T {
        match self {
            Self::Inline { len, data } => {
                let cur = usize::from(*len);
                assert!(index < cur, "removal index {index} out of bounds ({cur})");
                let removed = data[index];
                data.copy_within(index + 1..cur, index);
                *len -= 1;
                removed
            }
            Self::Heap(v) => v.remove(index),
        }
    }

    /// Clear all elements without reallocating.
    #[inline]
    pub fn clear(&mut self) {
        match self {
            Self::Inline { len, .. } => *len = 0,
            Self::Heap(v) => v.clear(),
        }
    }

    /// Truncate to `new_len` elements.
    #[inline]
    pub fn truncate(&mut self, new_len: usize) {
        match self {
            Self::Inline { len, .. } => {
                if new_len < usize::from(*len) {
                    *len = new_len as u8;
                }
            }
            Self::Heap(v) => v.truncate(new_len),
        }
    }

    /// Retain only elements matching `predicate`, preserving order.
    pub fn retain<F: FnMut(&T) -> bool>(&mut self, mut predicate: F) {
        match self {
            Self::Inline { len, data } => {
                let cur = usize::from(*len);
                let mut write = 0usize;
                for read in 0..cur {
                    if predicate(&data[read]) {
                        data[write] = data[read];
                        write += 1;
                    }
                }
                *len = write as u8;
            }
            Self::Heap(v) => v.retain(predicate),
        }
    }

    /// Append all elements from `slice`.
    pub fn extend_from_slice(&mut self, slice: &[T]) {
        if slice.is_empty() {
            return;
        }
        match self {
            Self::Inline { len, data } => {
                let cur = usize::from(*len);
                let new_len = cur + slice.len();
                if new_len <= N {
                    data[cur..new_len].copy_from_slice(slice);
                    *len = new_len as u8;
                } else {
                    let mut v = Vec::with_capacity(new_len);
                    v.extend_from_slice(&data[..cur]);
                    v.extend_from_slice(slice);
                    *self = Self::Heap(Box::new(v));
                }
            }
            Self::Heap(v) => v.extend_from_slice(slice),
        }
    }

    /// Copy elements into a newly allocated `Vec<T>`.
    #[inline]
    pub fn to_vec(&self) -> Vec<T> {
        self.as_slice().to_vec()
    }
}

impl<T: Copy + Default, const N: usize> Clone for SmallInlineVec<T, N> {
    #[inline]
    fn clone(&self) -> Self {
        match self {
            Self::Inline { len, data } => Self::Inline {
                len: *len,
                data: *data,
            },
            Self::Heap(v) => Self::from_slice(v.as_slice()),
        }
    }
}

impl<T: Copy + Default + PartialEq, const N: usize> PartialEq for SmallInlineVec<T, N> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl<T: Copy + Default + Eq, const N: usize> Eq for SmallInlineVec<T, N> {}

impl<T: Copy + Default + PartialEq, const N: usize> PartialEq<[T]> for SmallInlineVec<T, N> {
    #[inline]
    fn eq(&self, other: &[T]) -> bool {
        self.as_slice() == other
    }
}

impl<T: Copy + Default + PartialEq, const N: usize> PartialEq<&[T]> for SmallInlineVec<T, N> {
    #[inline]
    fn eq(&self, other: &&[T]) -> bool {
        self.as_slice() == *other
    }
}

impl<T: Copy + Default + PartialEq, const N: usize> PartialEq<Vec<T>> for SmallInlineVec<T, N> {
    #[inline]
    fn eq(&self, other: &Vec<T>) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl<T: Copy + Default, const N: usize> Deref for SmallInlineVec<T, N> {
    type Target = [T];

    #[inline]
    fn deref(&self) -> &Self::Target {
        self.as_slice()
    }
}

impl<T: Copy + Default, const N: usize> DerefMut for SmallInlineVec<T, N> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.as_mut_slice()
    }
}

impl<T: Copy + Default, const N: usize> AsRef<[T]> for SmallInlineVec<T, N> {
    #[inline]
    fn as_ref(&self) -> &[T] {
        self.as_slice()
    }
}

impl<T: Copy + Default, const N: usize> AsMut<[T]> for SmallInlineVec<T, N> {
    #[inline]
    fn as_mut(&mut self) -> &mut [T] {
        self.as_mut_slice()
    }
}

impl<T: Copy + Default, const N: usize> From<&[T]> for SmallInlineVec<T, N> {
    #[inline]
    fn from(slice: &[T]) -> Self {
        Self::from_slice(slice)
    }
}

impl<T: Copy + Default, const N: usize> From<Vec<T>> for SmallInlineVec<T, N> {
    #[inline]
    fn from(vec: Vec<T>) -> Self {
        Self::from_vec(vec)
    }
}

impl<T: Copy + Default, const N: usize> FromIterator<T> for SmallInlineVec<T, N> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        let mut out = Self::new();
        for item in iter {
            out.push(item);
        }
        out
    }
}

impl<T: Copy + Default, const N: usize> Extend<T> for SmallInlineVec<T, N> {
    fn extend<I: IntoIterator<Item = T>>(&mut self, iter: I) {
        for item in iter {
            self.push(item);
        }
    }
}

impl<'a, T: Copy + Default, const N: usize> IntoIterator for &'a SmallInlineVec<T, N> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.as_slice().iter()
    }
}

impl<'a, T: Copy + Default, const N: usize> IntoIterator for &'a mut SmallInlineVec<T, N> {
    type Item = &'a mut T;
    type IntoIter = std::slice::IterMut<'a, T>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.as_mut_slice().iter_mut()
    }
}

/// Owned iterator over [`SmallInlineVec`] that avoids heap allocation for inline storage.
pub enum SmallInlineIntoIter<T, const N: usize> {
    Inline {
        index: usize,
        len: usize,
        data: [T; N],
    },
    Heap(std::vec::IntoIter<T>),
}

impl<T: Copy + Default, const N: usize> Iterator for SmallInlineIntoIter<T, N> {
    type Item = T;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Inline { index, len, data } => {
                if *index < *len {
                    let item = data[*index];
                    *index += 1;
                    Some(item)
                } else {
                    None
                }
            }
            Self::Heap(iter) => iter.next(),
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let rem = match self {
            Self::Inline { index, len, .. } => *len - *index,
            Self::Heap(iter) => iter.len(),
        };
        (rem, Some(rem))
    }
}

impl<T: Copy + Default, const N: usize> ExactSizeIterator for SmallInlineIntoIter<T, N> {}

impl<T: Copy + Default, const N: usize> IntoIterator for SmallInlineVec<T, N> {
    type Item = T;
    type IntoIter = SmallInlineIntoIter<T, N>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        match self {
            Self::Inline { len, data } => SmallInlineIntoIter::Inline {
                index: 0,
                len: usize::from(len),
                data,
            },
            Self::Heap(v) => SmallInlineIntoIter::Heap((*v).into_iter()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{IrNodeSlot, NodeId, Operand, OperandId, OperationData};

    #[test]
    fn inline_and_spill_operations_preserve_order() {
        let mut list: SmallInlineVec<u32, 4> = SmallInlineVec::new();
        assert!(list.is_empty());
        assert!(!list.is_spilled());

        for i in 0..4 {
            list.push(i * 10);
        }
        assert!(!list.is_spilled());
        assert_eq!(list.as_slice(), &[0, 10, 20, 30]);

        // Spill on 5th push.
        list.push(40);
        assert!(list.is_spilled());
        assert_eq!(list.as_slice(), &[0, 10, 20, 30, 40]);

        // Insert / remove / retain on spilled storage.
        list.insert(2, 15);
        assert_eq!(list.as_slice(), &[0, 10, 15, 20, 30, 40]);
        assert_eq!(list.remove(2), 15);
        list.retain(|&x| x != 20);
        assert_eq!(list.as_slice(), &[0, 10, 30, 40]);

        // Clone re-inlines when length fits in N.
        let cloned = list.clone();
        assert!(!cloned.is_spilled());
        assert_eq!(cloned, list);

        // Owned iteration without heap allocation.
        let collected: Vec<u32> = cloned.into_iter().collect();
        assert_eq!(collected, vec![0, 10, 30, 40]);
    }

    #[test]
    fn inline_insert_remove_extend_retain_boundary() {
        let mut list: SmallInlineVec<u32, 3> = SmallInlineVec::from_one(2);
        list.insert(0, 1);
        list.insert(2, 3);
        assert!(!list.is_spilled());
        assert_eq!(list.as_slice(), &[1, 2, 3]);

        // Insert at boundary triggers spill.
        list.insert(1, 9);
        assert!(list.is_spilled());
        assert_eq!(list.as_slice(), &[1, 9, 2, 3]);

        let mut inline2: SmallInlineVec<u32, 4> = SmallInlineVec::from_slice(&[1, 2]);
        inline2.extend_from_slice(&[3, 4]);
        assert!(!inline2.is_spilled());
        assert_eq!(inline2.remove(1), 2);
        assert_eq!(inline2.as_slice(), &[1, 3, 4]);
        inline2.retain(|&x| x >= 3);
        assert_eq!(inline2.as_slice(), &[3, 4]);
        inline2.extend_from_slice(&[5, 6, 7]);
        assert!(inline2.is_spilled());
        assert_eq!(inline2.as_slice(), &[3, 4, 5, 6, 7]);
    }

    #[test]
    fn compact_ir_struct_sizes_stay_within_budget() {
        assert_eq!(std::mem::size_of::<SmallInlineVec<OperandId, 2>>(), 16);
        assert_eq!(std::mem::size_of::<SmallInlineVec<OperandId, 4>>(), 24);
        assert_eq!(std::mem::size_of::<SmallInlineVec<NodeId, 4>>(), 24);
        assert!(
            std::mem::size_of::<Operand>() <= 40,
            "Operand grew to {}",
            std::mem::size_of::<Operand>()
        );
        assert!(
            std::mem::size_of::<OperationData>() <= 104,
            "OperationData grew to {}",
            std::mem::size_of::<OperationData>()
        );
        assert!(
            std::mem::size_of::<IrNodeSlot>() <= 128,
            "IrNodeSlot grew to {}",
            std::mem::size_of::<IrNodeSlot>()
        );
    }
}
