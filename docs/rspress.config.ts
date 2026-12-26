import * as path from "node:path";
import { defineConfig } from "@rspress/core";

import katex from "rspress-plugin-katex";
import viz from "rspress-plugin-viz";

export default defineConfig({
    root: path.join(__dirname, "src"),
    outDir: path.join(__dirname, "doc_build"),
    title: "Kojiro",
    base: "/kojiro",
    plugins: [katex(), viz()],
    // llms.txt / llms-full.txt: built into @rspress/core since 2.1 (with @rspress/plugin-llms too, both
    // write the same files and the build fails).
    llms: true,
    globalStyles: path.join(__dirname, "theme/main.css"),
    markdown: {
        link: {
            checkDeadLinks: false,
        },
    },
    themeConfig: {
        lastUpdated: {
            author: true,
        },
        editLink: {
            docRepoBaseUrl:
                "https://github.com/nv0skar/kojiro/tree/main/docs/src",
        },
        socialLinks: [
            {
                icon: "github",
                mode: "link",
                content: "https://github.com/nv0skar/kojiro",
            },
        ],
        llmsUI: true,
    },
});
