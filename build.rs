#[cfg(windows)]
const WINDOWS_MANIFEST: &str = r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
    <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
        <security>
            <requestedPrivileges>
                <requestedExecutionLevel level="asInvoker" uiAccess="false" />
            </requestedPrivileges>
        </security>
    </trustInfo>
    <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
        <application>
            <!-- Windows 10 / 11 -->
            <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}" />
        </application>
    </compatibility>
    <application xmlns="urn:schemas-microsoft-com:asm.v3">
        <windowsSettings>
            <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
            <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
            <heapType xmlns="http://schemas.microsoft.com/SMI/2020/WindowsSettings">SegmentHeap</heapType>
        </windowsSettings>
    </application>
    <dependency>
        <dependentAssembly>
            <assemblyIdentity
                type="win32"
                name="Microsoft.Windows.Common-Controls"
                version="6.0.0.0"
                processorArchitecture="*"
                publicKeyToken="6595b64144ccf1df"
            />
        </dependentAssembly>
    </dependency>
</assembly>"#;

fn main() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").expect("Cargo provides the target OS");
    assert!(
        matches!(target_os.as_str(), "windows" | "macos"),
        "lyrel desktop supports Windows and macOS only; for Linux use cargo build --workspace --exclude lyrel (lyrel-core, lyrel-server and lyrel-cli remain supported)"
    );
    if target_os == "macos" {
        // Keep the desktop runtime floor independent of the SDK selected for Fast.
        println!("cargo:rustc-link-arg-bin=lyrel-app=-mmacosx-version-min=15.0");
    }
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=assets/favicon.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/favicon.ico");
        // gpui-kit passes `windows-manifest-provided-by-host` to gpui-fast, so
        // with gpui-pre disabled the host binary must embed the Common Controls
        // v6 + PerMonitorV2 manifest required by gpui-fast-windows (`TaskDialogIndirect`).
        res.set_manifest(WINDOWS_MANIFEST);
        // 产品／发布者元数据不等同于 Authenticode 证书身份。
        res.set("ProductName", "lyrel");
        res.set("FileDescription", "lyrel");
        res.set("CompanyName", "dlivxpr");
        if let Err(e) = res.compile() {
            println!("cargo:warning=failed to embed Windows resources: {e}");
        }
    }
}
