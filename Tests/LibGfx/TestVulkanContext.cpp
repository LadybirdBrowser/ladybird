/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <LibGfx/VulkanContext.h>
#include <LibTest/TestCase.h>

TEST_CASE(vulkan_requires_the_named_device)
{
    VkApplicationInfo application {};
    application.sType = VK_STRUCTURE_TYPE_APPLICATION_INFO;
    application.apiVersion = VK_API_VERSION_1_1;
    VkInstanceCreateInfo info {};
    info.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO;
    info.pApplicationInfo = &application;
    VkInstance instance;
    if (vkCreateInstance(&info, nullptr, &instance) != VK_SUCCESS) {
        warnln("No Vulkan instance, skipping device selection");
        return;
    }
    ScopeGuard destroy_instance = [&] { vkDestroyInstance(instance, nullptr); };

    uint32_t count = 0;
    if (vkEnumeratePhysicalDevices(instance, &count, nullptr) != VK_SUCCESS || !count) {
        warnln("No Vulkan devices, skipping device selection");
        return;
    }
    auto device = MUST(Gfx::pick_physical_device(instance, {}));
    auto identity = Gfx::gpu_device_identity_of(device);
    EXPECT_EQ(MUST(Gfx::pick_physical_device(instance, identity)), device);
    identity.bytes[VK_UUID_SIZE] ^= 0xff;
    EXPECT(Gfx::pick_physical_device(instance, identity).is_error());
}
