import Foundation

/// The size a browser gives an SVG image: its width and height, else its view
/// box, else 300 by 150.
public enum VectorImageSize {
    public static func of(_ svg: String) -> CGSizeValue? {
        guard let open = svg.range(of: #"<svg\b[^>]*>"#, options: .regularExpression) else { return nil }
        let tag = String(svg[open])
        func attribute(_ name: String) -> String? {
            guard let found = tag.range(of: #"\s\#(name)\s*=\s*("[^"]*"|'[^']*')"#, options: .regularExpression) else { return nil }
            return tag[found].split(separator: "=", maxSplits: 1).last.map { $0.trimmingCharacters(in: .whitespaces).trimmingCharacters(in: CharacterSet(charactersIn: "\"'")) }
        }
        func length(_ name: String) -> Double? {
            attribute(name).flatMap { Double($0.hasSuffix("px") ? String($0.dropLast(2)) : $0) }.flatMap { $0 > 0 ? $0 : nil }
        }
        let box = (attribute("viewBox") ?? "").split { ", \n\t".contains($0) }.compactMap { Double($0) }
        let ratio = box.count == 4 && box[2] > 0 && box[3] > 0 ? box[2] / box[3] : nil
        switch (length("width"), length("height")) {
        case (let width?, let height?): return CGSizeValue(width: width, height: height)
        case (let width?, nil): return CGSizeValue(width: width, height: ratio.map { width / $0 } ?? 150)
        case (nil, let height?): return CGSizeValue(width: ratio.map { height * $0 } ?? 300, height: height)
        case (nil, nil): return ratio == nil ? CGSizeValue(width: 300, height: 150) : CGSizeValue(width: box[2], height: box[3])
        }
    }
}
