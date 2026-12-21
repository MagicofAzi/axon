fn main() {
    let args = std::env::args_os().collect::<Vec<_>>();
    if args.len() != 3 || args[1] != "init" {
        eprintln!("usage: axon-room-node init <new-private-directory>");
        std::process::exit(2);
    }
    if let Err(e) = axon_mobile_lab::room::seed(std::path::Path::new(&args[2])) {
        eprintln!("Room setup failed: {e}");
        std::process::exit(1);
    }
    println!(
        "Four room identities created; install each participant’s own private directory only."
    );
}
