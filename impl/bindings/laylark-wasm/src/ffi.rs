//! The single-threaded C boundary. There is one driver per instance.
use super::{buffers::Input, port::Call, *};
use std::{
    cell::{Cell, RefCell},
    pin::Pin,
    task::{Context, Waker},
};

type Task = Pin<Box<dyn Future<Output = ()>>>;

thread_local! {
    static TASK: RefCell<Option<Task>> = const { RefCell::new(None) };
    static ID: Cell<u32> = const { Cell::new(0) };
}

fn pin<F: Future<Output = ()> + 'static>(f: F) -> Result<Task> {
    let mut v = Vec::new();
    v.try_reserve_exact(1).map_err(|_| Failure::Reduce)?;
    v.push(f);
    let ptr = Box::into_raw(v.into_boxed_slice()).cast::<F>();
    // SAFETY: This unique boxed slice contains exactly one initialized F.
    // Its allocation has the layout of F. Transfer ownership once, then pin
    // before the first poll. No reference or second owner survives the cast.
    let task = unsafe { Box::from_raw(ptr) };
    Ok(Box::into_pin(task))
}

fn status<T: Default>(result: Result<T>) -> T {
    port::set_error(result.as_ref().err().copied());
    result.unwrap_or_default()
}
fn active(id: u32) -> bool {
    id != 0 && ID.get() == id && TASK.with_borrow(Option::is_some)
}

fn drive(id: u32, call: impl FnOnce() -> Result<Call>) -> u32 {
    port::clear();
    let result = TASK.with_borrow_mut(|state| {
        let task = state.as_mut().filter(|_| ID.get() == id).ok_or(Failure::Session)?;
        port::submit(call()?);
        if task.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_ready() {
            *state = None;
            buffers::clear();
            return Err(Failure::Session);
        }
        Ok(())
    });
    if let Err(e) = result {
        port::set_error(Some(e));
    }
    port::code()
}

// SAFETY: The binding exclusively owns this version symbol and exports only a scalar.
#[unsafe(no_mangle)]
pub extern "C" fn ll_abi_version() -> u32 {
    1
}

// SAFETY: This unique constructor returns an integer token, never a Rust reference.
#[unsafe(no_mangle)]
pub extern "C" fn ll_session_new(limit: u32) -> u32 {
    port::clear();
    status(TASK.with_borrow_mut(|s| {
        if s.is_some() {
            return Err(Failure::Busy);
        }
        if limit > MAX_LIMIT {
            return Err(Failure::Invalid);
        }
        let id = ID.get().checked_add(1).ok_or(Failure::Session)?;
        *s = Some(pin(driver::serve(if limit == 0 { DEFAULT_LIMIT } else { limit }))?);
        ID.set(id);
        Ok(id)
    }))
}

// SAFETY: This unique destructor checks the current generation before dropping owned storage.
#[unsafe(no_mangle)]
pub extern "C" fn ll_session_drop(id: u32) -> u32 {
    port::clear();
    if active(id) {
        TASK.with_borrow_mut(|s| *s = None);
        buffers::clear();
        port::release();
    } else {
        port::set_error(Some(Failure::Session));
    }
    port::code()
}

// SAFETY: Unique input allocator. The owned block stays live until release or session drop.
#[unsafe(no_mangle)]
pub extern "C" fn ll_alloc(len: u32) -> usize {
    status(if active(ID.get()) { buffers::allocate(len) } else { Err(Failure::Session) })
}

// SAFETY: Unique release symbol. Only a matching live allocation can be dropped.
#[unsafe(no_mangle)]
pub extern "C" fn ll_dealloc(ptr: usize, len: u32) -> u32 {
    status(Input::release(ptr, len));
    port::code()
}

// SAFETY: Unique request symbol. Both address pairs are checked against the allocation table.
#[unsafe(no_mangle)]
pub extern "C" fn ll_request(id: u32, ptr: usize, len: u32, binary: usize, n: u32) -> u32 {
    drive(id, || {
        let data = Input::checked(binary, n)?;
        let input = Input::checked(ptr, len)?;
        if len > MAX_CONTROL || (ptr == binary && ptr != 0) {
            return Err(Failure::Buffer);
        }
        input.read(|bytes| {
            let text = std::str::from_utf8(bytes).map_err(|_| Failure::Invalid)?;
            match Json::parse(text) {
                Ok(json) => {
                    if len > FRAME
                        && !matches!(
                            request::op(&json).ok(),
                            Some("render_rgba" | "viewport_texts")
                        )
                    {
                        return Err(Failure::Buffer);
                    }
                    Ok(Call::Request(json, data))
                }
                Err(_) if len <= FRAME => evaluation::duplicate::rejected(text),
                Err(_) => Err(Failure::Buffer),
            }
        })
    })
}

// SAFETY: Unique poll symbol. The non-reentrant driver validates the session token.
#[unsafe(no_mangle)]
pub extern "C" fn ll_poll(id: u32) -> u32 {
    drive(id, || Ok(Call::Poll))
}

// SAFETY: Unique feed symbol. The address is a validated input key, never dereferenced.
#[unsafe(no_mangle)]
pub extern "C" fn ll_feed(id: u32, ticket: u32, ptr: usize, len: u32) -> u32 {
    drive(id, || Ok(Call::Feed(ticket, Input::checked(ptr, len)?)))
}

// SAFETY: Unique accessors return only scalar offsets and lengths for stable
// instance-owned output slots or static error strings. Each name occurs once.
macro_rules! getter {
    ($name:ident,$expression:expr) => {
        // SAFETY: This expansion defines one reserved ll_ getter with no arguments.
        #[unsafe(no_mangle)]
        pub extern "C" fn $name() -> usize {
            $expression
        }
    };
}
getter!(ll_result_ptr, port::output(false).0);
getter!(ll_result_len, port::output(false).1);
getter!(ll_binary_ptr, port::output(true).0);
getter!(ll_binary_len, port::output(true).1);
getter!(ll_error_ptr, port::error().map_or(0, |e| e.text().as_ptr().addr()));
getter!(ll_error_len, port::error().map_or(0, |e| e.text().len()));

// SAFETY: Unique getter, returns only the current numeric status.
#[unsafe(no_mangle)]
pub extern "C" fn ll_error_code() -> u32 {
    port::code()
}
