fn main() {
    match cadpad_native_kernel::worker_path() {
        Some(path) if path.is_file() => println!("{}", path.display()),
        _ => {
            eprintln!("native worker was not built for this target");
            std::process::exit(1);
        }
    }
}
