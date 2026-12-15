fn main() {
    assert!(
        std::fs::read_to_string("proto/x.proto")
            .unwrap()
            .contains("proto3")
    );
    println!("cargo:rustc-env=PROTO_READ=yes");
}
