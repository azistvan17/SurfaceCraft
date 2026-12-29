// SurfaceCraft on Android: a NativeActivity around libsurfacecraft_android.so
// (apps/surfacecraft-android), which `cargo ndk` builds into src/main/jniLibs
// before the APK is packaged.

plugins {
    id("com.android.application")
}

val repo: File = rootDir.resolve("../../..").canonicalFile
// Comma-separated Android ABIs: -Psurfacecraft.abis=arm64-v8a,x86_64
val abis: List<String> = (findProperty("surfacecraft.abis") as String? ?: "arm64-v8a").split(",").map { it.trim() }
// The kernel is far too slow unoptimised, so even debug APKs carry a release build.
val cargoProfile: String = findProperty("surfacecraft.cargoProfile") as String? ?: "release"

// The version is the workspace's own (Cargo.toml), so the APK follows upstream.
val versionMatch: MatchResult = Regex("""(?m)^version = "(\d+)\.(\d+)\.(\d+)"""")
    .find(repo.resolve("Cargo.toml").readText())
    ?: error("no workspace version in ${repo.resolve("Cargo.toml")}")
val appVersionName: String = versionMatch.value.substringAfter('"').removeSuffix("\"")
val versionParts: List<Int> = versionMatch.groupValues.drop(1).take(3).map { it.toInt() }
val appVersionCode: Int = versionParts[0] * 1_000_000 + versionParts[1] * 10_000 + versionParts[2] * 100

base {
    archivesName = "SurfaceCraft-$appVersionName"
}

android {
    namespace = "dev.pawlus.surfacecraft"
    compileSdk = 36
    ndkVersion = "29.0.14206865"

    defaultConfig {
        applicationId = "dev.pawlus.surfacecraft"
        // Vulkan 1.1 (or GLES 3) era devices.
        minSdk = 26
        targetSdk = 36
        versionCode = appVersionCode
        versionName = appVersionName
        ndk {
            abiFilters += abis
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            // Signed with the debug key until the project has a release key.
            signingConfig = signingConfigs.getByName("debug")
        }
    }
}

// cargo from $CARGO_HOME or rustup's default place.
val cargo: String = listOfNotNull(System.getenv("CARGO_HOME"), System.getProperty("user.home") + "/.cargo")
    .map { File(it, "bin/cargo") }
    .firstOrNull { it.canExecute() }?.path ?: "cargo"

val cargoNdk by tasks.registering(Exec::class) {
    description = "Builds libsurfacecraft_android.so for ${abis.joinToString()} with cargo-ndk."
    workingDir = repo
    environment("PATH", File(cargo).parent + File.pathSeparator + System.getenv("PATH"))
    val args = mutableListOf(cargo, "ndk", "--platform", "26", "-o", file("src/main/jniLibs").path)
    abis.forEach { args += listOf("-t", it) }
    args += listOf("build", "-p", "surfacecraft-android", "--lib")
    if (cargoProfile == "release") args += "--release" else args += listOf("--profile", cargoProfile)
    commandLine(args)
}

tasks.named("preBuild") {
    dependsOn(cargoNdk)
}
