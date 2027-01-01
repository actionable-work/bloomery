use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::process::{self, Command};

fn main() {
    let mode = std::env::args().nth(1).unwrap();
    if mode == "session" {
        unsafe extern "C" {
            fn setsid() -> i32;
        }
        // SAFETY: the fixture detaches itself before reporting its connection.
        assert!(unsafe { setsid() } > 0);
    }
    if mode == "regroup" {
        unsafe extern "C" {
            fn getppid() -> i32;
            fn setpgid(pid: i32, group: i32) -> i32;
        }
        // SAFETY: move only this fixture into its supervisor's group.
        assert_eq!(unsafe { setpgid(0, getppid()) }, 0);
    }
    let socket = std::env::var_os("PROBE");
    let mut connection = socket
        .as_ref()
        .map(|path| UnixStream::connect(path).unwrap());
    if mode == "regroup" {
        connection
            .as_mut()
            .unwrap()
            .write_all(&process::id().to_ne_bytes())
            .unwrap();
    }
    if mode == "stopped" {
        unsafe extern "C" {
            fn raise(signal: i32) -> i32;
        }
        #[cfg(target_os = "macos")]
        let stop = 17;
        #[cfg(not(target_os = "macos"))]
        let stop = 19;
        // SAFETY: send SIGSTOP only to this fixture.
        unsafe {
            raise(stop);
        }
        return;
    }
    if mode == "command" {
        assert!(std::env::var("VALUE").is_ok_and(|value| value == "opaque-marker"));
        process::exit(23);
    }
    if matches!(mode.as_str(), "grandchild" | "session") {
        let _ = connection.as_mut().unwrap().read(&mut [0]);
        return;
    }
    if mode == "block" {
        let stream = connection.as_mut().unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_millis(900)))
            .unwrap();
        let _ = stream.read(&mut [0]);
        process::exit(7);
    }
    assert_eq!(std::fs::read_dir(".").unwrap().count(), 0);
    if mode == "fail" {
        eprintln!("E01");
        process::exit(1);
    }
    if mode == "tree" || mode == "escape" {
        let _child = Command::new(std::env::current_exe().unwrap())
            .arg(if mode == "tree" {
                "grandchild"
            } else {
                "session"
            })
            .spawn()
            .unwrap();
    }
    if mode == "slow" {
        connection.as_mut().unwrap().read_exact(&mut [0]).unwrap();
    }
    if mode == "broken" {
        eprintln!("E03 opaque-marker E04");
        println!(r#"{{!, "K":"opaque-marker"}}"#);
    } else if mode == "nested" {
        eprintln!("E03 opaque-marker E04");
        println!(r#"{{"K":[{{"A":"opaque-marker"}}]}}"#);
    } else if mode == "bad-name" {
        eprintln!("opaque-marker");
        println!(r#"{{"1":"opaque-marker"}}"#);
    } else if mode == "invalid" {
        println!("[]");
    } else if mode != "silent" {
        let key = std::env::var("KEY").unwrap_or_else(|_| "VALUE".into());
        println!("{{\"{key}\":\"opaque-marker\"}}");
        io::stdout().flush().unwrap();
    }
    if mode == "tree" {
        loop {
            std::thread::park();
        }
    }
    if mode == "unresponsive" || mode == "regroup" {
        let _ = connection.as_mut().unwrap().read(&mut [0]);
        return;
    }
    if mode == "noisy" {
        let bytes = vec![b'x'; 256 * 1024];
        io::stderr().write_all(&bytes).unwrap();
        io::stdout().write_all(&bytes).unwrap();
    }
    if mode == "echo" {
        eprintln!("opaque-marker");
    }
    assert_eq!(io::stdin().read(&mut [0]).unwrap(), 0);
    if mode == "unclean" {
        process::exit(4);
    }
    eprintln!("E02");
}
