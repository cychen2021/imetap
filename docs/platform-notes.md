# Platform notes

- Windows: Microsoft Pinyin has no supported API to set its mode in modern apps, so imetap sends the Windows IME toggle hotkey configured in your settings (read from the registry, `Ctrl+Space` by default). The mode is read from the taskbar's input indicator through UI Automation. Doubao and Mingkuai are controlled over their own named pipes.
- macOS: it needs the Accessibility permission, and the double-tap swaps the US source with the last-used Chinese one (Shuangpin if there is none) because there is no mode to read. Mingkuai is the exception: its mode is read and set over a Unix socket.
