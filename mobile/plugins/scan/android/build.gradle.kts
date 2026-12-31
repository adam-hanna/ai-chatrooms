import org.jetbrains.kotlin.gradle.dsl.JvmTarget

// The scan plugin of the phone app (docs/design-phone.md, section 8.1;
// #647): CameraX and ZXing core. No library of Google Play services or ML
// Kit (`src/lib.rs` has a test for it, and the Android release builds check
// the resolved classpath of the app: mobile/scripts/scan-checks.mjs).

plugins {
    id("com.android.library")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "dev.aichatrooms.scan"
    compileSdk = 36

    defaultConfig {
        minSdk = 24
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_1_8
        targetCompatibility = JavaVersion.VERSION_1_8
    }
}

kotlin {
    compilerOptions {
        jvmTarget = JvmTarget.JVM_1_8
    }
}

dependencies {
    // The versions of `tauri-plugin-barcode-scanner` 2.5.3, which this
    // plugin replaces on Android.
    val camerax = "1.5.1"
    implementation("androidx.core:core-ktx:1.9.0")
    implementation("androidx.appcompat:appcompat:1.6.0")
    implementation("androidx.camera:camera-core:$camerax")
    implementation("androidx.camera:camera-camera2:$camerax")
    implementation("androidx.camera:camera-lifecycle:$camerax")
    implementation("androidx.camera:camera-view:$camerax")
    // The decoder of the QR code (Apache-2.0). It has no dependency.
    implementation("com.google.zxing:core:3.5.3")
    // The decode test of `src/test/` runs on the JVM, with no phone.
    testImplementation("junit:junit:4.13.2")
    implementation(project(":tauri-android"))
}
