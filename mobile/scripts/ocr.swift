// Print the text of an image, one line for each text that the Vision
// framework of macOS finds. mobile/scripts/launch-ios.sh runs it on the
// screenshot of the iPhone simulator (docs/design-phone.md, section 21.3).
//
//   swift mobile/scripts/ocr.swift <image.png>
//
// It needs only macOS and the Swift of Xcode: nothing to install.

import Foundation
import ImageIO
import Vision

let arguments = CommandLine.arguments
guard arguments.count == 2 else {
  FileHandle.standardError.write(Data("usage: ocr.swift <image.png>\n".utf8))
  exit(2)
}
let url = URL(fileURLWithPath: arguments[1])
guard let source = CGImageSourceCreateWithURL(url as CFURL, nil),
  let image = CGImageSourceCreateImageAtIndex(source, 0, nil)
else {
  FileHandle.standardError.write(Data("ocr: cannot read \(arguments[1])\n".utf8))
  exit(1)
}
let request = VNRecognizeTextRequest()
request.recognitionLevel = .accurate
request.usesLanguageCorrection = false
do {
  try VNImageRequestHandler(cgImage: image, options: [:]).perform([request])
} catch {
  FileHandle.standardError.write(Data("ocr: \(error)\n".utf8))
  exit(1)
}
for observation in request.results ?? [] {
  if let text = observation.topCandidates(1).first?.string {
    print(text)
  }
}
