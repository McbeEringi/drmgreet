use std::cell::RefCell;

const LOG_LIMIT: usize = 8 * 1024;

thread_local! {
    static MESSAGES: RefCell<String> = const { RefCell::new(String::new()) };
}

pub(crate) fn report(message: String) {
    eprintln!("{message}");
    MESSAGES.with_borrow_mut(|messages| prepend(messages, &message));
}

pub(crate) fn take() -> String {
    MESSAGES.with_borrow_mut(std::mem::take)
}

pub(crate) fn prepend(log: &mut String, message: &str) {
    if message.is_empty() {
        return;
    }
    if !log.is_empty() {
        log.insert(0, '\n');
    }
    log.insert_str(0, message.trim_end());
    if log.len() > LOG_LIMIT {
        log.truncate(log.floor_char_boundary(LOG_LIMIT));
    }
}
