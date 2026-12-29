//! macOS Dock 메뉴의 `종료`처럼 `NSApplicationDelegate`로 바로 들어오는 종료 요청을 확인한다.
//!
//! GPUI 0.3.0은 `applicationShouldTerminate:`를 등록하지 않아 `⌘Q`와 창 닫기만 가로챌 수 있다.
//! `GPUIApplicationDelegate`에 메서드를 덧붙여 같은 `may_quit` 확인을 거치게 한다.

#[cfg(target_os = "macos")]
mod imp {
    use std::{
        cell::RefCell,
        ffi::{c_char, c_void},
        sync::Once,
    };

    const NS_TERMINATE_CANCEL: usize = 0;
    const NS_TERMINATE_NOW: usize = 1;

    type QuitCheck = Box<dyn FnMut() -> bool>;

    thread_local! {
        static SHOULD_QUIT: RefCell<Option<QuitCheck>> = const { RefCell::new(None) };
    }

    static REGISTER: Once = Once::new();

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn class_addMethod(
            cls: *mut c_void,
            name: *mut c_void,
            imp: extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> usize,
            types: *const c_char,
        ) -> i8;
    }

    extern "C" fn should_terminate(
        _this: *mut c_void,
        _sel: *mut c_void,
        _sender: *mut c_void,
    ) -> usize {
        let allow = SHOULD_QUIT.with(|slot| {
            let Some(mut check) = slot.borrow_mut().take() else {
                return true;
            };
            let allow = check();
            slot.borrow_mut().get_or_insert(check);
            allow
        });
        if allow {
            NS_TERMINATE_NOW
        } else {
            NS_TERMINATE_CANCEL
        }
    }

    pub fn install_quit_guard(check: impl FnMut() -> bool + 'static) {
        SHOULD_QUIT.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(check));
        });
        REGISTER.call_once(|| {
            // SAFETY: 메인 스레드에서 GPUI가 이미 등록한 GPUIApplicationDelegate 클래스에
            // applicationShouldTerminate: 메서드를 한 번만 추가한다.
            unsafe {
                let cls = objc_getClass(c"GPUIApplicationDelegate".as_ptr());
                if cls.is_null() {
                    return;
                }
                let sel = sel_registerName(c"applicationShouldTerminate:".as_ptr());
                let _ = class_addMethod(cls, sel, should_terminate, c"Q@:@".as_ptr());
            }
        });
    }

    pub fn clear_quit_guard() {
        SHOULD_QUIT.with(|slot| {
            slot.borrow_mut().take();
        });
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    pub fn install_quit_guard(_check: impl FnMut() -> bool + 'static) {}
    pub fn clear_quit_guard() {}
}

pub use imp::{clear_quit_guard, install_quit_guard};
