fn main() {
    #[cfg(target_os = "ios")]
    kojiro_mobile::ios_main();
    #[cfg(not(target_os = "ios"))]
    eprintln!("kojiro-mobile is the iOS executable; on desktop run `kojiro` (or `kojiro --ui phone`)");
}
