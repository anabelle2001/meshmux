import java.util.Properties

plugins {
    alias(libs.plugins.androidApplication)
}

// Release signing: android/keystore.properties with storeFile, storePassword and
// keyAlias. Never committed. Without it, release builds come out unsigned.
val keystore = Properties().apply {
    val file = rootProject.file("keystore.properties")
    if (file.exists()) file.inputStream().use { load(it) }
}

android {
    namespace = "dev.meshmux"
    compileSdk = 37

    defaultConfig {
        applicationId = "dev.meshmux"
        minSdk = 26
        targetSdk = 37
        versionCode = 10
        versionName = "0.3.3"
        // -Pabi=arm64-v8a makes a smaller APK for one kind of device.
        (project.findProperty("abi") as String?)?.let { ndk.abiFilters += it }
    }

    signingConfigs {
        if (keystore.isNotEmpty()) create("release") {
            storeFile = file(keystore.getProperty("storeFile"))
            storePassword = keystore.getProperty("storePassword")
            keyAlias = keystore.getProperty("keyAlias")
            keyPassword = storePassword
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            signingConfig = signingConfigs.findByName("release")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    packaging {
        // The prebuilt core libraries are already stripped (or not); don't touch them.
        jniLibs.keepDebugSymbols.add("**/*.so")
    }
}

dependencies {
    implementation(libs.androidx.appcompat)
    implementation(libs.androidx.recyclerview)
    implementation(libs.androidx.browser)
    implementation(libs.androidx.lifecycle.livedata)
    implementation(libs.material)

    testImplementation(libs.junit)
    // android.jar's org.json is a stub in JVM unit tests; use the real one.
    testImplementation(libs.json)
}
