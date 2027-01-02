/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

fn main() {
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some()
        && std::env::var_os("CARGO_FEATURE_MULTIPROCESS").is_some()
    {
        cc::Build::new()
            .cpp(true)
            .std("c++17")
            .flag("/EHsc")
            .file("sandboxing/windows_appcontainer.cpp")
            .compile("servo_appcontainer");
        println!("cargo:rustc-link-lib=userenv");
        println!("cargo:rustc-link-lib=advapi32");
        println!("cargo:rerun-if-changed=sandboxing/windows_appcontainer.h");
        println!("cargo:rerun-if-changed=sandboxing/windows_appcontainer.cpp");
    }
}
