fn main() {
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        let ico = std::path::Path::new("assets/ohmybeni.ico");
        if ico.exists() {
            res.set_icon(ico.to_str().unwrap());
        }
        res.set("ProductName", "OhMyBeni Desktop");
        res.set("FileDescription", "OhMyBeni Robotics Cockpit & Real-Time Daemon for MONDO Beni");
        res.set("CompanyName", "SOARLAB@NJU");
        if let Err(e) = res.compile() {
            println!("cargo:warning=winresource compile skipped: {e}");
        }
    }
}
