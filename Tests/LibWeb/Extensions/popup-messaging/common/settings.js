export async function readSetting() {
    return (await chrome.storage.local.get({ enabled: true })).enabled;
}
