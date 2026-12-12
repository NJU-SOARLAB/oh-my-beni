#!/usr/bin/env python3
"""Deterministic generator for apps/macos/OhMyBeni.xcodeproj (macOS 15.0+ Apple Silicon arm64)."""

from pathlib import Path
import hashlib

ROOT = Path(__file__).resolve().parents[2]
MACOS_DIR = ROOT / "apps" / "macos"
PROJ_DIR = MACOS_DIR / "OhMyBeni.xcodeproj"
SCHEME_DIR = PROJ_DIR / "xcshareddata" / "xcschemes"

SWIFT_SOURCES = [
    "OhMyBeniMacApp.swift",
    "MacAppDelegate.swift",
    "MacBeniDaemonBridge.swift",
    "MacEmbeddedDshRuntime.swift",
    "MacVideoToolboxDecoder.swift",
    "MacNativeAudioManager.swift",
    "MacKeychainStore.swift",
    "MacCockpitWebView.swift",
]

FRAMEWORKS = [
    ("BeniMobile.framework", "Frameworks/BeniMobile.framework"),
]


def uid(seed: str) -> str:
    return hashlib.sha256(f"ohmybeni-macos:{seed}".encode()).hexdigest()[:24].upper()


def generate():
    PROJ_DIR.mkdir(parents=True, exist_ok=True)
    SCHEME_DIR.mkdir(parents=True, exist_ok=True)

    file_refs = {}
    build_files = {}

    for src in SWIFT_SOURCES:
        file_refs[src] = uid(f"fileref:src:{src}")
        build_files[f"src:{src}"] = uid(f"buildfile:src:{src}")

    for name, _ in FRAMEWORKS:
        file_refs[name] = uid(f"fileref:fw:{name}")
        build_files[f"link:{name}"] = uid(f"buildfile:link:{name}")
        build_files[f"embed:{name}"] = uid(f"buildfile:embed:{name}")

    localized_info = uid("variant:InfoPlist.strings")
    localized_info_build = uid("buildfile:res:InfoPlist.strings")
    info_translations = {lang: uid(f"fileref:{lang}:InfoPlist.strings") for lang in ("en", "zh-Hans")}
    file_refs["Info.plist"] = uid("fileref:Info.plist")
    file_refs["Assets.xcassets"] = uid("fileref:Assets.xcassets")
    build_files["res:Assets.xcassets"] = uid("buildfile:res:Assets.xcassets")
    file_refs["staged"] = uid("fileref:Resources/staged")
    build_files["res:staged"] = uid("buildfile:res:staged")
    file_refs["OhMyBeni.app"] = uid("fileref:OhMyBeni.app")

    grp_main = uid("group:main")
    grp_sources = uid("group:Sources")
    grp_frameworks = uid("group:Frameworks")
    grp_resources = uid("group:Resources")
    grp_products = uid("group:Products")

    phase_sources = uid("phase:sources")
    phase_frameworks = uid("phase:frameworks")
    phase_resources = uid("phase:resources")
    phase_embed_fw = uid("phase:embed_frameworks")

    target_app = uid("target:OhMyBeni")
    project_id = uid("project:OhMyBeni")

    cfg_proj_debug = uid("cfg:proj:Debug")
    cfg_proj_release = uid("cfg:proj:Release")
    cfg_proj_list = uid("cfglist:proj")

    cfg_tgt_debug = uid("cfg:tgt:Debug")
    cfg_tgt_release = uid("cfg:tgt:Release")
    cfg_tgt_list = uid("cfglist:tgt")

    lines = [
        "// !$*UTF8*$!",
        "{",
        "\tarchiveVersion = 1;",
        "\tclasses = {",
        "\t};",
        "\tobjectVersion = 56;",
        "\tobjects = {",
        "",
        "/* Begin PBXBuildFile section */",
    ]

    for src in SWIFT_SOURCES:
        lines.append(
            f"\t\t{build_files[f'src:{src}']} /* {src} in Sources */ = {{isa = PBXBuildFile; fileRef = {file_refs[src]} /* {src} */; }};"
        )
    for name, _ in FRAMEWORKS:
        lines.append(
            f"\t\t{build_files[f'link:{name}']} /* {name} in Frameworks */ = {{isa = PBXBuildFile; fileRef = {file_refs[name]} /* {name} */; }};"
        )
        lines.append(
            f"\t\t{build_files[f'embed:{name}']} /* {name} in Embed Frameworks */ = {{isa = PBXBuildFile; fileRef = {file_refs[name]} /* {name} */; settings = {{ATTRIBUTES = (CodeSignOnCopy, RemoveHeadersOnCopy, ); }}; }};"
        )
    lines.append(
        f"\t\t{build_files['res:Assets.xcassets']} /* Assets.xcassets in Resources */ = {{isa = PBXBuildFile; fileRef = {file_refs['Assets.xcassets']} /* Assets.xcassets */; }};"
    )
    lines.append(
        f"\t\t{build_files['res:staged']} /* staged in Resources */ = {{isa = PBXBuildFile; fileRef = {file_refs['staged']} /* staged */; }};"
    )
    lines += [
        f"\t\t{localized_info_build} /* InfoPlist.strings in Resources */ = {{isa = PBXBuildFile; fileRef = {localized_info} /* InfoPlist.strings */; }};",
        "/* End PBXBuildFile section */",
        "",
        "/* Begin PBXCopyFilesBuildPhase section */",
        f"\t\t{phase_embed_fw} /* Embed Frameworks */ = {{",
        "\t\t\tisa = PBXCopyFilesBuildPhase;",
        "\t\t\tbuildActionMask = 2147483647;",
        '\t\t\tdstPath = "";',
        "\t\t\tdstSubfolderSpec = 10;",
        "\t\t\tfiles = (",
    ]
    for name, _ in FRAMEWORKS:
        lines.append(f"\t\t\t\t{build_files[f'embed:{name}']} /* {name} in Embed Frameworks */,")
    lines += [
        "\t\t\t);",
        '\t\t\tname = "Embed Frameworks";',
        "\t\t\trunOnlyForDeploymentPostprocessing = 0;",
        "\t\t};",
        "/* End PBXCopyFilesBuildPhase section */",
        "",
        "/* Begin PBXFileReference section */",
    ]

    for src in SWIFT_SOURCES:
        lines.append(
            f"\t\t{file_refs[src]} /* {src} */ = {{isa = PBXFileReference; lastKnownFileType = sourcecode.swift; path = {src}; sourceTree = \"<group>\"; }};"
        )
    for name, rel in FRAMEWORKS:
        lines.append(
            f"\t\t{file_refs[name]} /* {name} */ = {{isa = PBXFileReference; lastKnownFileType = wrapper.framework; name = {name}; path = {rel}; sourceTree = \"<group>\"; }};"
        )
    for lang, ref in info_translations.items():
        lines.append(
            f'\t\t{ref} /* {lang} */ = {{isa = PBXFileReference; lastKnownFileType = text.plist.strings; name = "{lang}"; path = "Resources/{lang}.lproj/InfoPlist.strings"; sourceTree = "<group>"; }};'
        )
    lines.append(
        f"\t\t{file_refs['Info.plist']} /* Info.plist */ = {{isa = PBXFileReference; lastKnownFileType = text.plist.xml; path = Info.plist; sourceTree = \"<group>\"; }};"
    )
    lines.append(
        f"\t\t{file_refs['Assets.xcassets']} /* Assets.xcassets */ = {{isa = PBXFileReference; lastKnownFileType = folder.assetcatalog; path = Assets.xcassets; sourceTree = \"<group>\"; }};"
    )
    lines.append(
        f"\t\t{file_refs['staged']} /* staged */ = {{isa = PBXFileReference; lastKnownFileType = folder; name = staged; path = Resources/staged; sourceTree = \"<group>\"; }};"
    )
    lines.append(
        f"\t\t{file_refs['OhMyBeni.app']} /* OhMyBeni.app */ = {{isa = PBXFileReference; explicitFileType = wrapper.application; includeInIndex = 0; path = OhMyBeni.app; sourceTree = BUILT_PRODUCTS_DIR; }};"
    )

    lines += [
        "/* End PBXFileReference section */",
        "",
        "/* Begin PBXFrameworksBuildPhase section */",
        f"\t\t{phase_frameworks} /* Frameworks */ = {{",
        "\t\t\tisa = PBXFrameworksBuildPhase;",
        "\t\t\tbuildActionMask = 2147483647;",
        "\t\t\tfiles = (",
    ]
    for name, _ in FRAMEWORKS:
        lines.append(f"\t\t\t\t{build_files[f'link:{name}']} /* {name} in Frameworks */,")
    lines += [
        "\t\t\t);",
        "\t\t\trunOnlyForDeploymentPostprocessing = 0;",
        "\t\t};",
        "/* End PBXFrameworksBuildPhase section */",
        "",
        "/* Begin PBXGroup section */",
        f"\t\t{grp_main} = {{",
        "\t\t\tisa = PBXGroup;",
        "\t\t\tchildren = (",
        f"\t\t\t\t{grp_sources} /* Sources */,",
        f"\t\t\t\t{grp_resources} /* Resources */,",
        f"\t\t\t\t{grp_frameworks} /* Frameworks */,",
        f"\t\t\t\t{file_refs['Info.plist']} /* Info.plist */,",
        f"\t\t\t\t{file_refs['Assets.xcassets']} /* Assets.xcassets */,",
        f"\t\t\t\t{grp_products} /* Products */,",
        "\t\t\t);",
        '\t\t\tsourceTree = "<group>";',
        "\t\t};",
        f"\t\t{grp_sources} /* Sources */ = {{",
        "\t\t\tisa = PBXGroup;",
        "\t\t\tchildren = (",
    ]
    for src in SWIFT_SOURCES:
        lines.append(f"\t\t\t\t{file_refs[src]} /* {src} */,")
    lines += [
        "\t\t\t);",
        "\t\t\tpath = Sources;",
        '\t\t\tsourceTree = "<group>";',
        "\t\t};",
        f"\t\t{grp_resources} /* Resources */ = {{",
        "\t\t\tisa = PBXGroup;",
        "\t\t\tchildren = (",
        f"\t\t\t\t{localized_info} /* InfoPlist.strings */,",
        f"\t\t\t\t{file_refs['staged']} /* staged */,",
        "\t\t\t);",
        "\t\t\tname = Resources;",
        '\t\t\tsourceTree = "<group>";',
        "\t\t};",
        f"\t\t{grp_frameworks} /* Frameworks */ = {{",
        "\t\t\tisa = PBXGroup;",
        "\t\t\tchildren = (",
    ]
    for name, _ in FRAMEWORKS:
        lines.append(f"\t\t\t\t{file_refs[name]} /* {name} */,")
    lines += [
        "\t\t\t);",
        "\t\t\tname = Frameworks;",
        '\t\t\tsourceTree = "<group>";',
        "\t\t};",
        f"\t\t{grp_products} /* Products */ = {{",
        "\t\t\tisa = PBXGroup;",
        "\t\t\tchildren = (",
        f"\t\t\t\t{file_refs['OhMyBeni.app']} /* OhMyBeni.app */,",
        "\t\t\t);",
        "\t\t\tname = Products;",
        '\t\t\tsourceTree = "<group>";',
        "\t\t};",
        "/* End PBXGroup section */",
        "",
        "/* Begin PBXNativeTarget section */",
        f"\t\t{target_app} /* OhMyBeni */ = {{",
        "\t\t\tisa = PBXNativeTarget;",
        f"\t\t\tbuildConfigurationList = {cfg_tgt_list} /* Build configuration list for PBXNativeTarget \"OhMyBeni\" */;",
        "\t\t\tbuildPhases = (",
        f"\t\t\t\t{phase_sources} /* Sources */,",
        f"\t\t\t\t{phase_frameworks} /* Frameworks */,",
        f"\t\t\t\t{phase_resources} /* Resources */,",
        f"\t\t\t\t{phase_embed_fw} /* Embed Frameworks */,",
        "\t\t\t);",
        "\t\t\tbuildRules = (",
        "\t\t\t);",
        "\t\t\tdependencies = (",
        "\t\t\t);",
        "\t\t\tname = OhMyBeni;",
        "\t\t\tproductName = OhMyBeni;",
        f"\t\t\tproductReference = {file_refs['OhMyBeni.app']} /* OhMyBeni.app */;",
        '\t\t\tproductType = "com.apple.product-type.application";',
        "\t\t};",
        "/* End PBXNativeTarget section */",
        "",
        "/* Begin PBXProject section */",
        f"\t\t{project_id} /* Project object */ = {{",
        "\t\t\tisa = PBXProject;",
        "\t\t\tattributes = {",
        "\t\t\t\tBuildIndependentTargetsInParallel = 1;",
        "\t\t\t\tLastSwiftUpdateCheck = 2600;",
        "\t\t\t\tLastUpgradeCheck = 2600;",
        "\t\t\t\tTargetAttributes = {",
        f"\t\t\t\t\t{target_app} = {{",
        "\t\t\t\t\t\tCreatedOnToolsVersion = 26.0;",
        "\t\t\t\t\t};",
        "\t\t\t\t};",
        "\t\t\t};",
        f"\t\t\tbuildConfigurationList = {cfg_proj_list} /* Build configuration list for PBXProject \"OhMyBeni\" */;",
        '\t\t\tcompatibilityVersion = "Xcode 15.0";',
        "\t\t\tdevelopmentRegion = zh_CN;",
        "\t\t\thasScannedForEncodings = 0;",
        "\t\t\tknownRegions = (",
        "\t\t\t\ten,",
        '\t\t\t\t"zh-Hans",',
        "\t\t\t\tzh_CN,",
        "\t\t\t\tBase,",
        "\t\t\t);",
        f"\t\t\tmainGroup = {grp_main};",
        f"\t\t\tproductRefGroup = {grp_products} /* Products */;",
        '\t\t\tprojectDirPath = "";',
        '\t\t\tprojectRoot = "";',
        "\t\t\ttargets = (",
        f"\t\t\t\t{target_app} /* OhMyBeni */,",
        "\t\t\t);",
        "\t\t};",
        "/* End PBXProject section */",
        "",
        "/* Begin PBXResourcesBuildPhase section */",
        f"\t\t{phase_resources} /* Resources */ = {{",
        "\t\t\tisa = PBXResourcesBuildPhase;",
        "\t\t\tbuildActionMask = 2147483647;",
        "\t\t\tfiles = (",
        f"\t\t\t\t{build_files['res:Assets.xcassets']} /* Assets.xcassets in Resources */,",
        f"\t\t\t\t{localized_info_build} /* InfoPlist.strings in Resources */,",
        f"\t\t\t\t{build_files['res:staged']} /* staged in Resources */,",
        "\t\t\t);",
        "\t\t\trunOnlyForDeploymentPostprocessing = 0;",
        "\t\t};",
        "/* End PBXResourcesBuildPhase section */",
        "",
        "/* Begin PBXSourcesBuildPhase section */",
        f"\t\t{phase_sources} /* Sources */ = {{",
        "\t\t\tisa = PBXSourcesBuildPhase;",
        "\t\t\tbuildActionMask = 2147483647;",
        "\t\t\tfiles = (",
    ]
    for src in SWIFT_SOURCES:
        lines.append(f"\t\t\t\t{build_files[f'src:{src}']} /* {src} in Sources */,")
    lines += [
        "\t\t\t);",
        "\t\t\trunOnlyForDeploymentPostprocessing = 0;",
        "\t\t};",
        "/* End PBXSourcesBuildPhase section */",
        "",
        "/* Begin PBXVariantGroup section */",
        f"\t\t{localized_info} /* InfoPlist.strings */ = {{",
        "\t\t\tisa = PBXVariantGroup;",
        "\t\t\tchildren = (",
        *[f"\t\t\t\t{ref} /* {lang} */," for lang, ref in info_translations.items()],
        "\t\t\t);",
        "\t\t\tname = InfoPlist.strings;",
        '\t\t\tsourceTree = "<group>";',
        "\t\t};",
        "/* End PBXVariantGroup section */",
        "",
        "/* Begin XCBuildConfiguration section */",
        f"\t\t{cfg_proj_debug} /* Debug */ = {{",
        "\t\t\tisa = XCBuildConfiguration;",
        "\t\t\tbuildSettings = {",
        "\t\t\t\tALWAYS_SEARCH_USER_PATHS = NO;",
        "\t\t\t\tARCHS = arm64;",
        "\t\t\t\tCLANG_ENABLE_MODULES = YES;",
        "\t\t\t\tCLANG_ENABLE_OBJC_ARC = YES;",
        "\t\t\t\tCOPY_PHASE_STRIP = NO;",
        "\t\t\t\tDEBUG_INFORMATION_FORMAT = dwarf;",
        "\t\t\t\tENABLE_TESTABILITY = YES;",
        "\t\t\t\tENABLE_USER_SCRIPT_SANDBOXING = NO;",
        "\t\t\t\tMACOSX_DEPLOYMENT_TARGET = 15.0;",
        "\t\t\t\tONLY_ACTIVE_ARCH = YES;",
        "\t\t\t\tSDKROOT = macosx;",
        "\t\t\t\tSWIFT_ACTIVE_COMPILATION_CONDITIONS = DEBUG;",
        '\t\t\t\tSWIFT_OPTIMIZATION_LEVEL = "-Onone";',
        "\t\t\t\tSWIFT_VERSION = 6.0;",
        "\t\t\t};",
        "\t\t\tname = Debug;",
        "\t\t};",
        f"\t\t{cfg_proj_release} /* Release */ = {{",
        "\t\t\tisa = XCBuildConfiguration;",
        "\t\t\tbuildSettings = {",
        "\t\t\t\tALWAYS_SEARCH_USER_PATHS = NO;",
        "\t\t\t\tARCHS = arm64;",
        "\t\t\t\tCLANG_ENABLE_MODULES = YES;",
        "\t\t\t\tCLANG_ENABLE_OBJC_ARC = YES;",
        "\t\t\t\tCOPY_PHASE_STRIP = NO;",
        '\t\t\t\tDEBUG_INFORMATION_FORMAT = "dwarf-with-dsym";',
        "\t\t\t\tENABLE_NS_ASSERTIONS = NO;",
        "\t\t\t\tENABLE_USER_SCRIPT_SANDBOXING = NO;",
        "\t\t\t\tMACOSX_DEPLOYMENT_TARGET = 15.0;",
        "\t\t\t\tSDKROOT = macosx;",
        "\t\t\t\tSWIFT_COMPILATION_MODE = wholemodule;",
        '\t\t\t\tSWIFT_OPTIMIZATION_LEVEL = "-O";',
        "\t\t\t\tSWIFT_VERSION = 6.0;",
        "\t\t\t};",
        "\t\t\tname = Release;",
        "\t\t};",
        f"\t\t{cfg_tgt_debug} /* Debug */ = {{",
        "\t\t\tisa = XCBuildConfiguration;",
        "\t\t\tbuildSettings = {",
        "\t\t\t\tARCHS = arm64;",
        "\t\t\t\tASSETCATALOG_COMPILER_APPICON_NAME = AppIcon;",
        "\t\t\t\tASSETCATALOG_COMPILER_GLOBAL_ACCENT_COLOR_NAME = AccentColor;",
        '\t\t\t\tCODE_SIGN_IDENTITY = "-";',
        "\t\t\t\tCODE_SIGN_INJECT_BASE_ENTITLEMENTS = NO;",
        "\t\t\t\tCODE_SIGN_STYLE = Manual;",
        "\t\t\t\tCOMBINE_HIDPI_IMAGES = YES;",
        "\t\t\t\tCURRENT_PROJECT_VERSION = 1;",
        "\t\t\t\tENABLE_APP_SANDBOX = NO;",
        "\t\t\t\tENABLE_HARDENED_RUNTIME = NO;",
        "\t\t\t\tFRAMEWORK_SEARCH_PATHS = (",
        '\t\t\t\t\t"$(inherited)",',
        '\t\t\t\t\t"$(PROJECT_DIR)/Frameworks",',
        "\t\t\t\t);",
        "\t\t\t\tGENERATE_INFOPLIST_FILE = NO;",
        "\t\t\t\tINFOPLIST_FILE = Info.plist;",
        "\t\t\t\tLD_RUNPATH_SEARCH_PATHS = (",
        '\t\t\t\t\t"$(inherited)",',
        '\t\t\t\t\t"@executable_path/../Frameworks",',
        "\t\t\t\t);",
        "\t\t\t\tMACOSX_DEPLOYMENT_TARGET = 15.0;",
        "\t\t\t\tMARKETING_VERSION = 0.1.1;",
        "\t\t\t\tOTHER_LDFLAGS = (",
        '\t\t\t\t\t"$(inherited)",',
        '\t\t\t\t\t"-weak_framework",',
        '\t\t\t\t\t"Speech",',
        "\t\t\t\t);",
        "\t\t\t\tPRODUCT_BUNDLE_IDENTIFIER = com.soarlab.ohmybeni.macos;",
        '\t\t\t\tPRODUCT_NAME = "$(TARGET_NAME)";',
        "\t\t\t\tSWIFT_EMIT_LOC_STRINGS = YES;",
        "\t\t\t};",
        "\t\t\tname = Debug;",
        "\t\t};",
        f"\t\t{cfg_tgt_release} /* Release */ = {{",
        "\t\t\tisa = XCBuildConfiguration;",
        "\t\t\tbuildSettings = {",
        "\t\t\t\tARCHS = arm64;",
        "\t\t\t\tASSETCATALOG_COMPILER_APPICON_NAME = AppIcon;",
        "\t\t\t\tASSETCATALOG_COMPILER_GLOBAL_ACCENT_COLOR_NAME = AccentColor;",
        '\t\t\t\tCODE_SIGN_IDENTITY = "-";',
        "\t\t\t\tCODE_SIGN_INJECT_BASE_ENTITLEMENTS = NO;",
        "\t\t\t\tCODE_SIGN_STYLE = Manual;",
        "\t\t\t\tCOMBINE_HIDPI_IMAGES = YES;",
        "\t\t\t\tCURRENT_PROJECT_VERSION = 1;",
        "\t\t\t\tENABLE_APP_SANDBOX = NO;",
        "\t\t\t\tENABLE_HARDENED_RUNTIME = NO;",
        "\t\t\t\tFRAMEWORK_SEARCH_PATHS = (",
        '\t\t\t\t\t"$(inherited)",',
        '\t\t\t\t\t"$(PROJECT_DIR)/Frameworks",',
        "\t\t\t\t);",
        "\t\t\t\tGENERATE_INFOPLIST_FILE = NO;",
        "\t\t\t\tINFOPLIST_FILE = Info.plist;",
        "\t\t\t\tLD_RUNPATH_SEARCH_PATHS = (",
        '\t\t\t\t\t"$(inherited)",',
        '\t\t\t\t\t"@executable_path/../Frameworks",',
        "\t\t\t\t);",
        "\t\t\t\tMACOSX_DEPLOYMENT_TARGET = 15.0;",
        "\t\t\t\tMARKETING_VERSION = 0.1.1;",
        "\t\t\t\tOTHER_LDFLAGS = (",
        '\t\t\t\t\t"$(inherited)",',
        '\t\t\t\t\t"-weak_framework",',
        '\t\t\t\t\t"Speech",',
        "\t\t\t\t);",
        "\t\t\t\tPRODUCT_BUNDLE_IDENTIFIER = com.soarlab.ohmybeni.macos;",
        '\t\t\t\tPRODUCT_NAME = "$(TARGET_NAME)";',
        "\t\t\t\tSWIFT_EMIT_LOC_STRINGS = YES;",
        "\t\t\t};",
        "\t\t\tname = Release;",
        "\t\t};",
        "/* End XCBuildConfiguration section */",
        "",
        "/* Begin XCConfigurationList section */",
        f'\t\t{cfg_proj_list} /* Build configuration list for PBXProject "OhMyBeni" */ = {{',
        "\t\t\tisa = XCConfigurationList;",
        "\t\t\tbuildConfigurations = (",
        f"\t\t\t\t{cfg_proj_debug} /* Debug */,",
        f"\t\t\t\t{cfg_proj_release} /* Release */,",
        "\t\t\t);",
        "\t\t\tdefaultConfigurationIsVisible = 0;",
        "\t\t\tdefaultConfigurationName = Release;",
        "\t\t};",
        f'\t\t{cfg_tgt_list} /* Build configuration list for PBXNativeTarget "OhMyBeni" */ = {{',
        "\t\t\tisa = XCConfigurationList;",
        "\t\t\tbuildConfigurations = (",
        f"\t\t\t\t{cfg_tgt_debug} /* Debug */,",
        f"\t\t\t\t{cfg_tgt_release} /* Release */,",
        "\t\t\t);",
        "\t\t\tdefaultConfigurationIsVisible = 0;",
        "\t\t\tdefaultConfigurationName = Release;",
        "\t\t};",
        "/* End XCConfigurationList section */",
        "\t};",
        f"\trootObject = {project_id} /* Project object */;",
        "}",
        "",
    ]

    (PROJ_DIR / "project.pbxproj").write_text("\n".join(lines), encoding="utf-8")

    scheme_xml = f"""<?xml version="1.0" encoding="UTF-8"?>
<Scheme
   LastUpgradeVersion = "2600"
   version = "1.7">
   <BuildAction
      parallelizeBuildables = "YES"
      buildImplicitDependencies = "YES">
      <BuildActionEntries>
         <BuildActionEntry
            buildForTesting = "YES"
            buildForRunning = "YES"
            buildForProfiling = "YES"
            buildForArchiving = "YES"
            buildForAnalyzing = "YES">
            <BuildableReference
               BuildableIdentifier = "primary"
               BlueprintIdentifier = "{target_app}"
               BuildableName = "OhMyBeni.app"
               BlueprintName = "OhMyBeni"
               ReferencedContainer = "container:OhMyBeni.xcodeproj">
            </BuildableReference>
         </BuildActionEntry>
      </BuildActionEntries>
   </BuildAction>
   <LaunchAction
      buildConfiguration = "Debug"
      selectedDebuggerIdentifier = "Xcode.DebuggerFoundation.Debugger.LLDB"
      selectedLauncherIdentifier = "Xcode.DebuggerFoundation.Launcher.LLDB"
      launchStyle = "0"
      useCustomWorkingDirectory = "NO"
      ignoresPersistentStateOnLaunch = "NO"
      debugDocumentVersioning = "YES"
      debugServiceExtension = "internal"
      allowLocationSimulation = "YES">
      <BuildableProductRunnable
         runnableDebuggingMode = "0">
         <BuildableReference
            BuildableIdentifier = "primary"
            BlueprintIdentifier = "{target_app}"
            BuildableName = "OhMyBeni.app"
            BlueprintName = "OhMyBeni"
            ReferencedContainer = "container:OhMyBeni.xcodeproj">
         </BuildableReference>
      </BuildableProductRunnable>
   </LaunchAction>
   <ProfileAction
      buildConfiguration = "Release"
      shouldUseLaunchSchemeArgsEnv = "YES"
      savedToolIdentifier = ""
      useCustomWorkingDirectory = "NO"
      debugDocumentVersioning = "YES">
      <BuildableProductRunnable
         runnableDebuggingMode = "0">
         <BuildableReference
            BuildableIdentifier = "primary"
            BlueprintIdentifier = "{target_app}"
            BuildableName = "OhMyBeni.app"
            BlueprintName = "OhMyBeni"
            ReferencedContainer = "container:OhMyBeni.xcodeproj">
         </BuildableReference>
      </BuildableProductRunnable>
   </ProfileAction>
   <ArchiveAction
      buildConfiguration = "Release"
      revealArchiveInOrganizer = "YES">
   </ArchiveAction>
</Scheme>
"""
    (SCHEME_DIR / "OhMyBeni.xcscheme").write_text(scheme_xml, encoding="utf-8")
    print(f"Generated {PROJ_DIR}")


if __name__ == "__main__":
    generate()
