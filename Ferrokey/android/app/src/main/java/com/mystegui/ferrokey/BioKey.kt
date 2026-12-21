package com.mystegui.ferrokey

import android.app.Activity
import android.hardware.biometrics.BiometricManager
import android.hardware.biometrics.BiometricPrompt
import android.os.Build
import android.os.CancellationSignal
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.KeyProperties
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * Fingerprint unlock. The vault key (not the master password) is encrypted with a Keystore key
 * that only works right after a fingerprint check, and stops working if fingerprints change.
 */
object BioKey {
    private const val ALIAS = "ferrokey_vault_key"

    @Suppress("DEPRECATION")
    fun available(a: Activity): Boolean = when {
        Build.VERSION.SDK_INT >= 30 -> a.getSystemService(BiometricManager::class.java)
            .canAuthenticate(BiometricManager.Authenticators.BIOMETRIC_STRONG) == BiometricManager.BIOMETRIC_SUCCESS
        Build.VERSION.SDK_INT >= 29 ->
            a.getSystemService(BiometricManager::class.java).canAuthenticate() == BiometricManager.BIOMETRIC_SUCCESS
        else -> a.packageManager.hasSystemFeature("android.hardware.fingerprint")
    }

    private fun keystore() = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }

    private fun secretKey(create: Boolean): SecretKey? {
        (keystore().getKey(ALIAS, null) as? SecretKey)?.let { return it }
        if (!create) return null
        val gen = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        gen.init(
            KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .setUserAuthenticationRequired(true)
                .setInvalidatedByBiometricEnrollment(true)
                .build()
        )
        return gen.generateKey()
    }

    fun forget(prefs: Prefs) {
        prefs.bioBlob = null
        runCatching { keystore().deleteEntry(ALIAS) }
    }

    /** Asks for a fingerprint, then stores the wrapped vault key. */
    fun enable(a: Activity, vaultKey: ByteArray, done: (Boolean, String?) -> Unit) {
        val cipher = try {
            Cipher.getInstance("AES/GCM/NoPadding").apply { init(Cipher.ENCRYPT_MODE, secretKey(true)) }
        } catch (e: KeyPermanentlyInvalidatedException) {
            runCatching { keystore().deleteEntry(ALIAS) }
            return enable(a, vaultKey, done)
        } catch (e: Exception) {
            return done(false, e.message)
        }
        prompt(a, a.getString(R.string.bio_enable_title), cipher) { c, err ->
            if (c == null) return@prompt done(false, err)
            val ct = c.doFinal(vaultKey)
            Prefs(a).bioBlob = c.iv + ct
            vaultKey.fill(0)
            done(true, null)
        }
    }

    /** Asks for a fingerprint and returns the vault key, or an error message. */
    fun unlock(a: Activity, done: (ByteArray?, String?) -> Unit) {
        val prefs = Prefs(a)
        val blob = prefs.bioBlob ?: return done(null, null)
        val cipher = try {
            val k = secretKey(false) ?: run { forget(prefs); return done(null, a.getString(R.string.bio_changed)) }
            Cipher.getInstance("AES/GCM/NoPadding").apply {
                init(Cipher.DECRYPT_MODE, k, GCMParameterSpec(128, blob, 0, 12))
            }
        } catch (e: KeyPermanentlyInvalidatedException) {
            forget(prefs); return done(null, a.getString(R.string.bio_changed))
        } catch (e: Exception) {
            return done(null, e.message)
        }
        prompt(a, a.getString(R.string.bio_unlock_title), cipher) { c, err ->
            if (c == null) return@prompt done(null, err)
            done(try { c.doFinal(blob, 12, blob.size - 12) } catch (e: Exception) { null }, null)
        }
    }

    private fun prompt(a: Activity, title: String, cipher: Cipher, done: (Cipher?, String?) -> Unit) {
        val b = BiometricPrompt.Builder(a).setTitle(title)
            .setNegativeButton(a.getString(R.string.use_password), a.mainExecutor) { _, _ -> done(null, null) }
        if (Build.VERSION.SDK_INT >= 30) b.setAllowedAuthenticators(BiometricManager.Authenticators.BIOMETRIC_STRONG)
        b.build().authenticate(BiometricPrompt.CryptoObject(cipher), CancellationSignal(), a.mainExecutor,
            object : BiometricPrompt.AuthenticationCallback() {
                override fun onAuthenticationSucceeded(r: BiometricPrompt.AuthenticationResult) = done(r.cryptoObject.cipher, null)
                override fun onAuthenticationError(code: Int, msg: CharSequence) =
                    done(null, if (code == BiometricPrompt.BIOMETRIC_ERROR_USER_CANCELED || code == BiometricPrompt.BIOMETRIC_ERROR_CANCELED) null else msg.toString())
            })
    }
}
