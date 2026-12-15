include!("src/cli.rs");

fn main() {
    assert!(include_str!("schema.json").contains(CLI));
    println!("cargo:rustc-cfg=bloomery_banner");
    println!("cargo:rustc-env=MSG_BANNER=[Bloomery System]");
}
