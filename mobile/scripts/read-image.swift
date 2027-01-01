// Prints the text in an image, one line each: read-image <file>
import Foundation
import Vision

let request = VNRecognizeTextRequest()
let image = URL(fileURLWithPath: CommandLine.arguments[1])
try VNImageRequestHandler(url: image).perform([request])
for line in request.results ?? [] {
  print(line.topCandidates(1).first?.string ?? "")
}
