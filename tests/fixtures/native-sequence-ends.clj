(ns portable.sequence-ends)

(defn ends [xs]
  [(last xs) (butlast xs)])

(let [e clojure.lang.PersistentQueue/EMPTY]
  (prn [:empty (ends nil) (ends '()) (ends []) (ends {}) (ends e)])
  (prn [:one (ends '[nil]) (ends '(7)) (ends [:only]) (ends (conj e nil))])
  (prn [:nil-last (ends '(1 nil)) (ends [1 nil]) (ends (into e [1 nil]))]))

(let [m {:a nil nil :found :b false}
      tail (last m)
      prefix (butlast m)]
  (prn [:map (key tail) (val tail) (instance? clojure.lang.MapEntry tail)
        prefix (key (first prefix)) (val (second prefix))
        (instance? clojure.lang.MapEntry (second prefix))]))
(prn [:entry (ends (find {:k 1} :k))])

(defn indirect [l b input]
  [(l input) (b input)])
(prn [:indirect (indirect clojure.core/last butlast [1 2 3])])

(let [m (map (fn [x] (prn [:mapped x]) x) '(0 1 nil))]
  (prn :map-created)
  (prn [:mapped-last (last m)])
  (prn [:mapped-memo (butlast m) (last m) (butlast m)]))

(defn terminal [tag]
  (lazy-seq (prn [:terminal tag]) nil))

(let [left (concat (lazy-seq (prn :start-last) '(nil :final)) (terminal :last))
      right (concat (lazy-seq (prn :start-butlast) '(nil :final)) (terminal :butlast))]
  (prn :streams-created)
  (prn [:stream-last (last left) (last left)])
  (prn [:stream-butlast (butlast right) (butlast right)]))

(defn observe-chunks [label input]
  (let [mapped (map (fn [x]
                      (when (or (= x 0) (= x 31) (= x 32))
                        (prn [:chunk-step label x]))
                      x)
                    (butlast input))]
    (prn [:chunk-created label])
    (prn [:chunk-first label (first mapped)])
    (prn [:chunk-count label (count mapped)])))

(let [data '(0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17
             18 19 20 21 22 23 24 25 26 27 28 29 30 31 32 33 34)]
  (observe-chunks :list data)
  (observe-chunks :mapped (map (fn [x] x) data))
  (observe-chunks :stream (concat (lazy-seq data) nil)))
