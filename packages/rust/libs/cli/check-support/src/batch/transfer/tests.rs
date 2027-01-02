//! One test per listed error. The messages are `msg` fields that Nix 2.35.6
//! and Determinate Nix 3.26.0 (2.36.1) wrote with `--log-format internal-json`,
//! colors included, unless noted.
use super::only_transfer_errors;

fn accepted(message: &str) -> bool {
    only_transfer_errors(&[message.to_owned()])
}

#[test]
fn an_unresolved_host_is_a_transfer_error() {
    assert!(accepted(
        "\u{1b}[31;1merror:\u{1b}[0m unable to download '\u{1b}[35;1mhttp://nowhere.invalid/f\u{1b}[0m': \u{1b}[35;1mCould not resolve hostname\u{1b}[0m (\u{1b}[35;1m6\u{1b}[0m) \u{1b}[35;1mCould not resolve host: nowhere.invalid\u{1b}[0m"
    ));
}

#[test]
fn a_refused_connection_is_a_transfer_error() {
    assert!(accepted(
        "unable to download '\u{1b}[35;1mhttp://127.0.0.1:9/f\u{1b}[0m': \u{1b}[35;1mCould not connect to server\u{1b}[0m (\u{1b}[35;1m7\u{1b}[0m) \u{1b}[35;1mFailed to connect to 127.0.0.1:9 after 0 ms: Could not connect to server\u{1b}[0m"
    ));
}

#[test]
fn a_stalled_download_is_a_transfer_error() {
    assert!(accepted(
        "\u{1b}[31;1merror:\u{1b}[0m unable to download '\u{1b}[35;1mhttp://127.0.0.1:43525/xbj1ja7h4ar5kwf7vcydn0llcsirh6j8.narinfo\u{1b}[0m': \u{1b}[35;1mTimeout was reached\u{1b}[0m (\u{1b}[35;1m28\u{1b}[0m) \u{1b}[35;1mOperation too slow. Less than 1 bytes/sec transferred the last 1 seconds\u{1b}[0m"
    ));
}

#[test]
fn an_empty_reply_is_a_transfer_error() {
    assert!(accepted(
        "unable to download 'http://127.0.0.1:35975/f': Server returned nothing (no headers, no data) (52) Empty reply from server"
    ));
}

#[test]
fn a_reset_connection_is_a_transfer_error() {
    assert!(accepted(
        "unable to download 'http://127.0.0.1:35975/f': Failure when receiving data from the peer (56) Recv failure: Connection reset by peer"
    ));
}

/// The text in Nix's `filetransfer.cc`, as a run with a disabled cache printed it.
#[test]
fn waiting_too_long_for_a_connection_is_a_transfer_error() {
    assert!(accepted(
        "unable to download 'http://127.0.0.1:34149/01cxzn00md7var2i63dfrns52xy20vc8.narinfo': timed out waiting for a connection"
    ));
}

#[test]
fn a_server_error_and_its_answer_are_a_transfer_error() {
    assert!(accepted(
        "unable to download '\u{1b}[35;1mhttp://127.0.0.1:35975/f\u{1b}[0m': HTTP error \u{1b}[35;1m503\u{1b}[0m\u{1b}[35;1m\u{1b}[0m\n\nresponse body:\n\n\u{1b}[35;1m<html>busy</html>\u{1b}[0m"
    ));
}

#[test]
fn a_download_cut_off_half_way_is_a_transfer_error() {
    for cut in ["Transferred a partial file", "Timeout was reached"] {
        assert!(accepted(&format!(
            "unable to download 'http://127.0.0.1:43525/f': HTTP error 200 (curl error: {cut})"
        )));
    }
}

#[test]
fn disabling_a_cache_is_a_transfer_error() {
    assert!(accepted(
        "disabling binary cache 'http://127.0.0.1:43525' for 60 seconds"
    ));
}

#[test]
fn the_trace_of_a_disabled_cache_is_a_transfer_error() {
    assert!(accepted(
        "\u{1b}[31;1merror:\u{1b}[0m\n       … substituter '\u{1b}[35;1mhttp://127.0.0.1:34149\u{1b}[0m' is temporarily disabled because of this error we received before\n\n       \u{1b}[31;1merror:\u{1b}[0m unable to download '\u{1b}[35;1mhttp://127.0.0.1:34149/01cxzn00md7var2i63dfrns52xy20vc8.narinfo\u{1b}[0m': timed out waiting for a connection"
    ));
}

#[test]
fn nothing_else_is_a_transfer_error() {
    for message in [
        "",
        "error:",
        "timed out after 3 seconds",
        "unable to download 'http://cache.example/f': HTTP error 404",
        "unable to download 'http://cache.example/f': HTTP error 200 (curl error: Failed writing received data to disk/application)",
        "unable to download 'http://cache.example/f': SSL peer certificate or SSH remote key was not OK (60) ",
        "unable to download 'not a url': Timeout was reached (28) ",
        "unable to download 'http://cache.example/f': SSL connect error (35) got (28) bytes",
        "unable to download 'http://cache.example/f': Timeout was reached (28) x\nerror: timed out after 3 seconds",
        "error:\n … substituter 'http://cache.example' is temporarily disabled because of this error we received before",
    ] {
        assert!(!accepted(message), "{message:?}");
    }
    assert!(!only_transfer_errors(&[]));
}
