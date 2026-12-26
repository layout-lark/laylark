//! Addresses are lookup keys. A host integer is never converted to a pointer.
use super::*;
use std::cell::RefCell;

const MAX_INPUT: u32 = 32 * MIB;

struct Block {
    storage: Vec<u8>,
    offset: usize,
    address: usize,
}

impl Block {
    fn new(len: u32) -> Result<Self> {
        if !(1..=MAX_INPUT).contains(&len) {
            return Err(Failure::Buffer);
        }
        let n = usize::try_from(len).map_err(|_| Failure::Buffer)?;
        let total = n.checked_add(7).ok_or(Failure::Buffer)?;
        let mut storage = Vec::<u8>::new();
        storage.try_reserve_exact(total).map_err(|_| Failure::Reduce)?;
        let base = storage.as_mut_ptr().addr();
        let address = base.checked_add(7).ok_or(Failure::Buffer)? & !7;
        let offset = address.checked_sub(base).ok_or(Failure::Buffer)?;
        storage.resize(offset.checked_add(n).ok_or(Failure::Buffer)?, 0);
        Ok(Self { storage, offset, address })
    }
    fn bytes(&self) -> &[u8] {
        &self.storage[self.offset..]
    }
}

thread_local! {
    static SLOTS: RefCell<[Option<Block>;2]> = const { RefCell::new([None,None]) };
}

pub(crate) fn allocate(len: u32) -> Result<usize> {
    if len == 0 {
        return Ok(0);
    }
    SLOTS.with_borrow_mut(|slots| {
        let slot = slots.iter_mut().find(|v| v.is_none()).ok_or(Failure::Busy)?;
        let block = Block::new(len)?;
        let address = block.address;
        *slot = Some(block);
        Ok(address)
    })
}

pub(crate) fn clear() {
    SLOTS.with_borrow_mut(|s| *s = [None, None]);
}

#[derive(Clone, Copy)]
pub(crate) struct Input {
    ptr: usize,
    pub(crate) len: u32,
}
impl Input {
    pub(crate) fn checked(ptr: usize, len: u32) -> Result<Self> {
        let input = Self { ptr, len };
        input.read(|_| Ok(input))
    }
    fn slot(self, slots: &[Option<Block>]) -> Result<usize> {
        let n = usize::try_from(self.len).map_err(|_| Failure::Buffer)?;
        if self.ptr == 0
            || !self.ptr.is_multiple_of(8)
            || !(1..=MAX_INPUT).contains(&self.len)
            || self.ptr.checked_add(n).is_none()
        {
            return Err(Failure::Buffer);
        }
        slots
            .iter()
            .position(|s| s.as_ref().is_some_and(|b| b.address == self.ptr && b.bytes().len() == n))
            .ok_or(Failure::Buffer)
    }
    pub(crate) fn read<T>(self, f: impl FnOnce(&[u8]) -> Result<T>) -> Result<T> {
        if self.ptr == 0 && self.len == 0 {
            return f(&[]);
        }
        SLOTS.with_borrow(|slots| {
            let slot = self.slot(slots)?;
            f(slots[slot].as_ref().ok_or(Failure::Buffer)?.bytes())
        })
    }
    pub(crate) fn release(ptr: usize, len: u32) -> Result<()> {
        if ptr == 0 && len == 0 {
            return Ok(());
        }
        SLOTS.with_borrow_mut(|slots| {
            let slot = Self { ptr, len }.slot(slots)?;
            slots[slot] = None;
            Ok(())
        })
    }
}

#[cfg(test)]
pub(crate) fn write(ptr: usize, bytes: &[u8]) {
    SLOTS.with_borrow_mut(|slots| {
        let b = slots.iter_mut().flatten().find(|b| b.address == ptr).unwrap();
        b.storage[b.offset..].copy_from_slice(bytes);
    });
}
