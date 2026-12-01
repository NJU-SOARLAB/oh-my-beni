(() => {
  const header = document.querySelector(".site-header");
  const updateHeader = () => {
    if (!header) return;
    header.classList.toggle("is-scrolled", window.scrollY > 28);
  };
  updateHeader();
  window.addEventListener("scroll", updateHeader, { passive: true });

  // Segmented gallery tabs
  const galleryTabs = document.querySelectorAll("[data-shot-tab]");
  const galleryImg = document.getElementById("gallery-image");
  const galleryDesc = document.getElementById("gallery-desc");
  galleryTabs.forEach((tab) => {
    tab.addEventListener("click", () => {
      galleryTabs.forEach((t) => t.setAttribute("aria-selected", String(t === tab)));
      if (!galleryImg || !galleryDesc) return;
      const nextSrc = tab.getAttribute("data-src");
      const nextAlt = tab.getAttribute("data-alt");
      const nextDesc = tab.getAttribute("data-desc");
      if (nextSrc && galleryImg.getAttribute("src") !== nextSrc) {
        galleryImg.classList.add("is-fading");
        const finish = () => galleryImg.classList.remove("is-fading");
        galleryImg.addEventListener("load", finish, { once: true });
        galleryImg.setAttribute("src", nextSrc);
        if (nextAlt) galleryImg.setAttribute("alt", nextAlt);
        window.setTimeout(finish, 260);
      }
      if (nextDesc) galleryDesc.textContent = nextDesc;
    });
  });

  // Segmented quickstart command tabs
  const cmdTabs = document.querySelectorAll("[data-cmd-tab]");
  const cmdCode = document.getElementById("quickstart-code");
  const cmdLabel = document.getElementById("quickstart-label");
  cmdTabs.forEach((tab) => {
    tab.addEventListener("click", () => {
      cmdTabs.forEach((t) => t.setAttribute("aria-selected", String(t === tab)));
      const targetId = tab.getAttribute("data-target");
      const tpl = targetId ? document.getElementById(targetId) : null;
      if (cmdCode && tpl) cmdCode.textContent = tpl.textContent.trim();
      if (cmdLabel) cmdLabel.textContent = tab.getAttribute("data-label") || "";
    });
  });

  // Copy terminal snippet
  const copyBtn = document.getElementById("copy-cmd");
  if (copyBtn && cmdCode) {
    copyBtn.addEventListener("click", async () => {
      const copiedText = copyBtn.getAttribute("data-copied") || "Copied";
      const idleText = copyBtn.getAttribute("data-idle") || "Copy";
      try {
        await navigator.clipboard.writeText(cmdCode.textContent || "");
        copyBtn.textContent = copiedText;
        window.setTimeout(() => {
          copyBtn.textContent = idleText;
        }, 1600);
      } catch (_err) {
        copyBtn.textContent = idleText;
      }
    });
  }

  // Click-to-zoom architecture lightbox
  const archTrigger = document.querySelector("[data-zoom-src]");
  const lightbox = document.getElementById("lightbox");
  const lightboxImg = document.getElementById("lightbox-img");
  if (archTrigger && lightbox && lightboxImg) {
    const closeBox = () => lightbox.classList.remove("is-open");
    archTrigger.addEventListener("click", () => {
      lightboxImg.setAttribute("src", archTrigger.getAttribute("data-zoom-src") || "");
      lightboxImg.setAttribute("alt", archTrigger.getAttribute("data-zoom-alt") || "");
      lightbox.classList.add("is-open");
    });
    lightbox.addEventListener("click", closeBox);
    window.addEventListener("keydown", (event) => {
      if (event.key === "Escape") closeBox();
    });
  }
})();
