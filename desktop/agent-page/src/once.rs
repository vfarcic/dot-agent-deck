//! The network rules, compiled once for all pages: WebKit compiles into a file, and
//! two pages compiling into it at once can both fail.

use std::cell::RefCell;
use std::thread::LocalKey;

type Waiting<T> = Box<dyn FnOnce(Option<&T>)>;

pub(crate) enum Once<T: 'static> {
    Not,
    Making(Vec<Waiting<T>>),
    Made(T),
}

/// Gives `then` the thing once there is one, or `None` where it could not be made.
/// `make` starts making it, and [`finish`] must follow; it is called only where
/// nobody else is at it.
pub(crate) fn want<T>(
    once: &'static LocalKey<RefCell<Once<T>>>,
    then: impl FnOnce(Option<&T>) + 'static,
    make: impl FnOnce(),
) {
    let first = once.with_borrow_mut(|once| match once {
        Once::Not => {
            *once = Once::Making(vec![Box::new(then)]);
            true
        }
        Once::Making(waiting) => {
            waiting.push(Box::new(then));
            false
        }
        Once::Made(made) => {
            then(Some(made));
            false
        }
    });
    if first {
        make();
    }
}

/// Hands on what was made. After a failure the next page tries again.
pub(crate) fn finish<T: Clone>(once: &'static LocalKey<RefCell<Once<T>>>, made: Option<T>) {
    let next = made.clone().map_or(Once::Not, Once::Made);
    if let Once::Making(waiting) = once.replace(next) {
        for then in waiting {
            then(made.as_ref());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    thread_local!(static THING: RefCell<Once<u8>> = const { RefCell::new(Once::Not) });

    #[test]
    fn it_is_made_once_and_again_only_after_a_failure() {
        let log: Rc<RefCell<Vec<String>>> = Rc::default();
        let page = |name: &'static str| {
            let (got, making) = (log.clone(), log.clone());
            want(
                &THING,
                move |thing| got.borrow_mut().push(format!("{name} {thing:?}")),
                move || making.borrow_mut().push("making".into()),
            );
        };
        page("a");
        page("b");
        finish(&THING, None);
        page("c");
        page("d");
        finish(&THING, Some(1));
        page("e");
        let expected = [
            "making",
            "a None",
            "b None",
            "making",
            "c Some(1)",
            "d Some(1)",
            "e Some(1)",
        ];
        assert_eq!(*log.borrow(), expected);
    }
}
