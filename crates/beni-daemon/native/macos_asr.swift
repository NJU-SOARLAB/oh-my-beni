import AVFoundation
import Foundation
import Speech

// Read already-installed on-device models only. This helper does not capture a
// microphone, request authorization, reserve assets, or initiate downloads.
@main
struct MacASR {
    @available(macOS 26.0, *)
    static func installedLocale(_ language: String, in locales: [Locale]) -> Locale? {
        let preferred = language == "en" ? ["en-US", "en"] : ["zh-Hans-CN", "zh-CN", "zh-Hans", "zh-SG"]
        for tag in preferred {
            if let locale = locales.first(where: { $0.identifier(.bcp47) == tag }) { return locale }
        }
        return language == "en" ? locales.first { $0.language.languageCode?.identifier == "en" } : nil
    }

    static func main() async {
        let args = Array(CommandLine.arguments.dropFirst())
        guard #available(macOS 26.0, *), SpeechTranscriber.isAvailable else { exit(1) }
        let locales = await SpeechTranscriber.installedLocales
        if args == ["--installed"] {
            for lang in ["en", "zh"] where installedLocale(lang, in: locales) != nil { print(lang) }
            return
        }
        guard args.count == 2, ["en", "zh"].contains(args[0]),
              let locale = installedLocale(args[0], in: locales) else { exit(2) }
        do {
            let transcriber = SpeechTranscriber(locale: locale, preset: .transcription)
            let analyzer = SpeechAnalyzer(modules: [transcriber])
            let audio = try AVAudioFile(forReading: URL(fileURLWithPath: args[1]))
            try await analyzer.start(inputAudioFile: audio, finishAfterFile: true)
            var transcript = ""
            for try await result in transcriber.results where result.isFinal {
                transcript += String(result.text.characters)
            }
            print(transcript.trimmingCharacters(in: .whitespacesAndNewlines))
        } catch {
            FileHandle.standardError.write(Data((error.localizedDescription + "\n").utf8))
            exit(3)
        }
    }
}
