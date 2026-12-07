fn main() {
    println!("cargo:rerun-if-changed=assets/disksweep.ico");
    #[cfg(windows)]
    {
        let mut res = winres::WindowsResource::new();
        res.set_icon("assets/disksweep.ico");
        res.set("ProductName", "DiskSweep");
        res.set("FileDescription", "DiskSweep - Native Windows Disk Cleaner");
        res.set("LegalCopyright", "DiskSweep Contributors");
        if let Err(err) = res.compile() {
            println!("cargo:warning=winres icon embedding skipped: {err}");
        }
    }
}
