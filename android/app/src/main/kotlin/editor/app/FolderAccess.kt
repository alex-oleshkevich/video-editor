package editor.app

import android.Manifest
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.os.storage.StorageManager
import android.provider.DocumentsContract
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.OpenDocumentTree
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.activity.result.contract.ActivityResultContracts.StartActivityForResult
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import java.io.File
import java.nio.file.Files

/** The provider of the folders that are on the phone itself. */
private const val PHONE_STORAGE = "com.android.externalstorage.documents"

/** `true` only when there surely is no project file: one that cannot be read is not missing. */
val File.isWithoutProject: Boolean get() = Files.notExists(File(this, PROJECT_FILE).toPath())

/** The folder behind the answer of the folder picker. `null` when it is not on this phone. */
fun Context.folderOf(tree: Uri): File? {
    if (tree.authority != PHONE_STORAGE) return null
    val documentId = DocumentsContract.getTreeDocumentId(tree)
    val root = volumeRoot(documentId.substringBefore(':'))?.canonicalFile ?: return null
    // Another app gives the uri, so the path must stay inside of its volume.
    val folder = File(root, documentId.substringAfter(':', "")).canonicalFile
    return folder.takeIf { it.toPath().startsWith(root.toPath()) }
}

private fun Context.volumeRoot(name: String): File? {
    if (name == "home") return File(Environment.getExternalStorageDirectory(), Environment.DIRECTORY_DOCUMENTS)
    val volume = getSystemService(StorageManager::class.java).storageVolumes
        .find { if (name == "primary") it.isPrimary else it.uuid.equals(name, ignoreCase = true) }
    // Android 10 lets an app write by path only to the storage of the phone, not to a card.
    return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
        volume?.directory
    } else {
        Environment.getExternalStorageDirectory().takeIf { volume?.isPrimary == true }
    }
}

private fun Context.hasFolderAccess() = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
    Environment.isExternalStorageManager()
} else {
    checkSelfPermission(Manifest.permission.WRITE_EXTERNAL_STORAGE) == PackageManager.PERMISSION_GRANTED
}

/** Returns what opens the folder picker, after the access that a folder needs. */
@Composable
fun rememberFolderOpener(onFolder: (Uri) -> Unit): () -> Unit {
    val context = LocalContext.current
    var isAsking by remember { mutableStateOf(false) }
    val picker = rememberLauncherForActivityResult(OpenDocumentTree()) { it?.let(onFolder) }
    val pickAfterAccess = { if (context.hasFolderAccess()) picker.launch(null) }
    val settings = rememberLauncherForActivityResult(StartActivityForResult()) { pickAfterAccess() }
    val permission = rememberLauncherForActivityResult(RequestPermission()) { pickAfterAccess() }

    if (isAsking) {
        Sheet(stringResource(R.string.folder_access), onClose = { isAsking = false }) {
            Text(stringResource(R.string.folder_access_hint), style = Type.body)
            Spacer(Modifier.height(24.dp))
            PrimaryButton(stringResource(R.string.allow_access), {
                isAsking = false
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    val app = Uri.fromParts("package", context.packageName, null)
                    settings.launch(Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION, app))
                } else {
                    permission.launch(Manifest.permission.WRITE_EXTERNAL_STORAGE)
                }
            })
        }
    }
    return { if (context.hasFolderAccess()) picker.launch(null) else isAsking = true }
}
