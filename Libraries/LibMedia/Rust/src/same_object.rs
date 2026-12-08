/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::sync::Arc;

// Whether two references are to one object, whichever of its traits each refers to it through.
pub fn same_object<A: ?Sized, B: ?Sized>(a: &Arc<A>, b: &Arc<B>) -> bool {
    std::ptr::addr_eq(Arc::as_ptr(a), Arc::as_ptr(b))
}

#[cfg(test)]
mod tests {
    use super::same_object;
    use std::fmt::Debug;
    use std::sync::Arc;

    #[test]
    fn references_to_one_object_are_the_same_through_any_type() {
        let concrete = Arc::new(7u32);
        let as_trait: Arc<dyn Debug> = concrete.clone();
        assert!(same_object(&concrete, &concrete.clone()));
        assert!(same_object(&concrete, &as_trait));
        assert!(same_object(&as_trait, &as_trait.clone()));
    }

    #[test]
    fn equal_objects_are_not_the_same() {
        let first: Arc<dyn Debug> = Arc::new(7u32);
        let second: Arc<dyn Debug> = Arc::new(7u32);
        assert!(!same_object(&first, &second));
    }
}
