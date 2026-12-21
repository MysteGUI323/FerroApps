import java.util.Properties
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.application")
}

// Same signing setup as MysteGUI Keyboard: keystore.properties in this folder, never shared.
val keystoreProps = Properties().apply {
    val f = rootProject.file("keystore.properties")
    if (f.exists()) f.inputStream().use { load(it) }
}
val hasReleaseKey = !keystoreProps.getProperty("storeFile").isNullOrBlank()

android {
    namespace = "com.mystegui.ferrokey"
    compileSdk = 36

    defaultConfig {
        applicationId = "com.mystegui.ferrokey"
        // 28: ChaCha20-Poly1305 and BiometricPrompt are built into Android from here.
        minSdk = 28
        targetSdk = 35
        versionCode = 1
        versionName = "0.1"
    }

    signingConfigs {
        if (hasReleaseKey) {
            create("release") {
                storeFile = file(keystoreProps.getProperty("storeFile"))
                storePassword = keystoreProps.getProperty("storePassword")
                keyAlias = keystoreProps.getProperty("keyAlias")
                keyPassword = keystoreProps.getProperty("keyPassword") ?: keystoreProps.getProperty("storePassword")
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            signingConfig = if (hasReleaseKey) signingConfigs.getByName("release") else {
                logger.warn("keystore.properties not found: the release APK is signed with the debug key.")
                signingConfigs.getByName("debug")
            }
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    testOptions { unitTests.isReturnDefaultValues = true }
}

kotlin {
    compilerOptions { jvmTarget.set(JvmTarget.JVM_17) }
}

dependencies {
    // Argon2id (the vault's key derivation). Android has no built-in Argon2.
    implementation("org.bouncycastle:bcprov-jdk18on:1.87")
    // Styles the login chips shown inside keyboards like MysteGUI Keyboard.
    implementation("androidx.autofill:autofill:1.3.0")
    testImplementation("junit:junit:4.13.2")
    // The JVM tests read the vault's JSON with the same org.json Android has built in.
    testImplementation("org.json:json:20261213")
}
