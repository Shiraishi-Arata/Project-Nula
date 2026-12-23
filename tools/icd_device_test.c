/*
 * icd_device_test.c - exercise the Nula ICD through the Vulkan loader:
 * instance -> physical device -> device + queue -> kbase-backed
 * host-visible memory allocation -> map/write/read -> free.
 */
#include <vulkan/vulkan.h>
#include <dlfcn.h>
#include <stdio.h>
#include <string.h>

int
main(void)
{
   void *h = dlopen("libvulkan.so.1", RTLD_NOW);
   if (!h) {
      printf("no loader: %s\n", dlerror());
      return 1;
   }
   PFN_vkGetInstanceProcAddr gipa =
      (PFN_vkGetInstanceProcAddr)dlsym(h, "vkGetInstanceProcAddr");
   PFN_vkCreateInstance create =
      (PFN_vkCreateInstance)gipa(NULL, "vkCreateInstance");
   VkApplicationInfo app = {
      .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO,
      .apiVersion = VK_API_VERSION_1_0,
   };
   VkInstanceCreateInfo ci = {
      .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
      .pApplicationInfo = &app,
   };
   VkInstance inst;
   VkResult r = create(&ci, NULL, &inst);
   printf("create-instance %d\n", r);
   if (r)
      return 1;

   PFN_vkEnumeratePhysicalDevices epd =
      (PFN_vkEnumeratePhysicalDevices)gipa(inst, "vkEnumeratePhysicalDevices");
   uint32_t n = 0;
   epd(inst, &n, NULL);
   printf("devices %u\n", n);
   if (!n)
      return 1;
   VkPhysicalDevice pd;
   epd(inst, &n, &pd);

   PFN_vkGetPhysicalDeviceProperties gpp =
      (PFN_vkGetPhysicalDeviceProperties)gipa(inst,
                                             "vkGetPhysicalDeviceProperties");
   VkPhysicalDeviceProperties props;
   gpp(pd, &props);
   printf("device %s api %u.%u\n", props.deviceName,
          VK_API_VERSION_MAJOR(props.apiVersion),
          VK_API_VERSION_MINOR(props.apiVersion));

   PFN_vkCreateDevice cd =
      (PFN_vkCreateDevice)gipa(inst, "vkCreateDevice");
   float prio = 1.0f;
   VkDeviceQueueCreateInfo qci = {
      .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
      .queueFamilyIndex = 0,
      .queueCount = 1,
      .pQueuePriorities = &prio,
   };
   VkDeviceCreateInfo dci = {
      .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
      .queueCreateInfoCount = 1,
      .pQueueCreateInfos = &qci,
   };
   VkDevice dev;
   r = cd(pd, &dci, NULL, &dev);
   printf("create-device %d\n", r);
   if (r)
      return 1;

   PFN_vkGetDeviceProcAddr gdpa =
      (PFN_vkGetDeviceProcAddr)dlsym(h, "vkGetDeviceProcAddr");
   PFN_vkGetDeviceQueue gdq =
      (PFN_vkGetDeviceQueue)gdpa(dev, "vkGetDeviceQueue");
   VkQueue q = NULL;
   gdq(dev, 0, 0, &q);
   printf("queue %s\n", q ? "ok" : "null");

   PFN_vkAllocateMemory am =
      (PFN_vkAllocateMemory)gdpa(dev, "vkAllocateMemory");
   VkMemoryAllocateInfo mai = {
      .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
      .allocationSize = 4096,
      .memoryTypeIndex = 0,
   };
   VkDeviceMemory mem = NULL;
   r = am(dev, &mai, NULL, &mem);
   printf("allocate-memory %d\n", r);

   if (r == VK_SUCCESS) {
      PFN_vkMapMemory mm = (PFN_vkMapMemory)gdpa(dev, "vkMapMemory");
      void *ptr = NULL;
      r = mm(dev, mem, 0, VK_WHOLE_SIZE, 0, &ptr);
      printf("map-memory %d ptr %p\n", r, ptr);
      if (r == VK_SUCCESS) {
         memset(ptr, 0x5a, 256);
         printf("mapped-bytes %02x %02x\n",
                ((unsigned char *)ptr)[0], ((unsigned char *)ptr)[255]);
         PFN_vkUnmapMemory um = (PFN_vkUnmapMemory)gdpa(dev, "vkUnmapMemory");
         um(dev, mem);
      }
      PFN_vkFreeMemory fm = (PFN_vkFreeMemory)gdpa(dev, "vkFreeMemory");
      fm(dev, mem, NULL);
      printf("freed\n");
   }

   /* Minimal compute submission: record a dispatch, submit, wait on a
    * fence.  No shader runs yet - this proves the queue path. */
   PFN_vkCreateCommandPool ccp =
      (PFN_vkCreateCommandPool)gdpa(dev, "vkCreateCommandPool");
   VkCommandPoolCreateInfo pci = {
      .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
      .queueFamilyIndex = 0,
   };
   VkCommandPool pool;
   printf("create-command-pool %d\n", ccp(dev, &pci, NULL, &pool));

   PFN_vkAllocateCommandBuffers acb =
      (PFN_vkAllocateCommandBuffers)gdpa(dev, "vkAllocateCommandBuffers");
   VkCommandBufferAllocateInfo cbai = {
      .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
      .commandPool = pool,
      .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY,
      .commandBufferCount = 1,
   };
   VkCommandBuffer cmd;
   printf("allocate-command-buffer %d\n", acb(dev, &cbai, &cmd));

   PFN_vkBeginCommandBuffer bcb =
      (PFN_vkBeginCommandBuffer)gdpa(dev, "vkBeginCommandBuffer");
   VkCommandBufferBeginInfo bi = {
      .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
   };
   bcb(cmd, &bi);
   PFN_vkCmdDispatch dispatch_fn = (PFN_vkCmdDispatch)gdpa(dev, "vkCmdDispatch");
   dispatch_fn(cmd, 1, 1, 1);
   PFN_vkEndCommandBuffer ecb =
      (PFN_vkEndCommandBuffer)gdpa(dev, "vkEndCommandBuffer");
   ecb(cmd);

   PFN_vkCreateFence cf = (PFN_vkCreateFence)gdpa(dev, "vkCreateFence");
   VkFenceCreateInfo fci = {.sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
   VkFence fence;
   cf(dev, &fci, NULL, &fence);

   PFN_vkQueueSubmit qs = (PFN_vkQueueSubmit)gdpa(dev, "vkQueueSubmit");
   VkSubmitInfo si = {
      .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO,
      .commandBufferCount = 1,
      .pCommandBuffers = &cmd,
   };
   printf("queue-submit %d\n", qs(q, 1, &si, fence));

   PFN_vkWaitForFences wff =
      (PFN_vkWaitForFences)gdpa(dev, "vkWaitForFences");
   printf("fence-wait %d\n", wff(dev, 1, &fence, VK_TRUE, 2000000000ull));

   PFN_vkDestroyDevice dd = (PFN_vkDestroyDevice)gdpa(dev, "vkDestroyDevice");
   dd(dev, NULL);
   PFN_vkDestroyInstance di =
      (PFN_vkDestroyInstance)gipa(inst, "vkDestroyInstance");
   di(inst, NULL);
   return 0;
}
