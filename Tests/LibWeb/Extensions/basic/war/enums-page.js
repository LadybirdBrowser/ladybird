// Reports a sample of the enum objects of the namespaces that the extension has.
const lines = [];
const show = (path, object) => lines.push(`${path}: ${object === undefined ? "absent" : JSON.stringify(object)}`);
show("webRequest.OnBeforeRequestOptions", browser.webRequest.OnBeforeRequestOptions);
show("webRequest.OnAuthRequiredOptions", browser.webRequest.OnAuthRequiredOptions);
// NB: Types that the browser does not produce are listed too.
show("webRequest.ResourceType.SPECULATIVE", browser.webRequest.ResourceType.SPECULATIVE);
show("webRequest.ResourceType.JSON", browser.webRequest.ResourceType.JSON);
show("scripting.ExecutionWorld", browser.scripting.ExecutionWorld);
show("tabs.TabStatus", browser.tabs.TabStatus);
show("tabs.ZoomSettingsScope", browser.tabs.ZoomSettingsScope);
show("windows.CreateType", browser.windows.CreateType);
show("runtime.PlatformArch.X86-64", browser.runtime.PlatformArch["X86-64"]);
show("runtime.OnInstalledReason", browser.runtime.OnInstalledReason);
show("runtime.ContextType", browser.runtime.ContextType);
show("extension.ViewType", browser.extension.ViewType);
show("extensionTypes.ImageFormat", browser.extensionTypes?.ImageFormat);
show("extensionTypes.RunAt", browser.extensionTypes?.RunAt);
show("extensionTypes.ExecutionWorld", browser.extensionTypes?.ExecutionWorld);
show("extensionTypes.CSSOrigin", chrome.extensionTypes?.CSSOrigin);
show("privacy.network.IPHandlingPolicy", browser.privacy.network.IPHandlingPolicy);
show("browserSettings.ColorManagementMode", browser.browserSettings.ColorManagementMode);
// NB: An item of the toolbar button has another name in a later manifest version.
show("contextMenus.ContextType.BROWSER_ACTION", browser.contextMenus.ContextType.BROWSER_ACTION);
show("contextMenus.ContextType.ACTION", browser.contextMenus.ContextType.ACTION);
show("idle.IdleState", browser.idle.IdleState);
show("management.ExtensionInstallType", browser.management.ExtensionInstallType);
show("notifications.PermissionLevel", browser.notifications.PermissionLevel);
show("publicSuffix.DomainEncoding", browser.publicSuffix.DomainEncoding);
show("webNavigation.TransitionQualifier", browser.webNavigation.TransitionQualifier);
// NB: The extension has no cookies permission, so it has no cookies namespace.
show("cookies", browser.cookies);
lines.push(`frozen: ${Object.isFrozen(browser.tabs.TabStatus)}, same in chrome: ${chrome.tabs.TabStatus.LOADING}`);
parent.postMessage(lines, "*");
