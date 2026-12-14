plugins {
    alias(libs.plugins.androidApplication)
}

android {
    namespace = "dev.meshmux"
    compileSdk = 37

    defaultConfig {
        applicationId = "dev.meshmux"
        minSdk = 26
        targetSdk = 37
        versionCode = 1
        versionName = "0.1.0"
    }

    buildTypes {
        release {
            isMinifyEnabled = false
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
