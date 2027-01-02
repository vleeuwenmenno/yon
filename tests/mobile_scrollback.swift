import Foundation

@main
struct CheckScrollback {
    static func main() throws {
        let data = #"{"screen":{"cols":40,"rows":2,"cx":0,"cy":0,"alternate":false,"scrolled":1,"cursor":true,"app_cursor":false,"runs":[]},"history":[{"number":0,"runs":[{"x":0,"y":0,"width":2,"text":"界","fg":1,"bg":2,"bold":true}],"cost":131},{"number":1,"runs":[],"cost":32}]}"#
        let reply = try JSONDecoder().decode(Reply.self, from: Data(data.utf8))
        var history = Scrollback()
        history.append(reply.history!)
        let screen = reply.screen!
        precondition(history.visible(before: screen).count == 1)
        precondition(history.text(with: screen) == "界\n")
        let alternate = Screen(cols: 40, rows: 2, cx: 0, cy: 0, cursor: true, app_cursor: false, alternate: true, scrolled: 2, runs: [])
        precondition(history.visible(before: alternate).isEmpty)
        history.append((2...4002).map { Past(number: UInt64($0), runs: [], cost: 32) })
        precondition(history.rows.count == 4000 && history.rows.first?.number == 3)
        history.append((4003...4010).map { Past(number: UInt64($0), runs: [], cost: 1024 * 1024) })
        precondition(history.rows.count == 4)
    }
}
