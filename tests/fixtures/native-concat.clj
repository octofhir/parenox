(ns portable.concat)

(def bias :original)
(defn delayed [label]
  (lazy-seq
    (prn [:capture-force label])
    [label bias]))

(def captured (delayed :local))
(def bias :updated)
(prn [:captured (first captured) (second captured) (first captured)])

(defn source [label values]
  (lazy-seq (prn [:force label]) values))

(let [result (concat (do (prn :prepare-empty) (source :empty []))
                     (do (prn :prepare-left) (source :left '(nil :a)))
                     (do (prn :prepare-right) (source :right [:b :c]))
                     (source :trailing []))]
  (prn [:created (if result :truthy :falsey)])
  (let [left-tail (rest result)]
    (prn :after-rest)
    (prn [:first (first result) (first result)])
    (prn [:left-tail (first left-tail)])
    (let [right-tail (rest left-tail)]
      (prn :after-second-rest)
      (prn [:right-tail (first right-tail) (first right-tail)]))
    (prn [:all (count result) (count result)])))

(let [result (concat (source :next-left '(1)) (source :next-right '(2)))]
  (prn [:next (first (next result))]))

(let [m (map (fn [x] (prn [:map-step x]) x) '(0 1 2))
      tail (rest m)]
  (prn :after-map-rest)
  (prn [:mapped-tail (first tail) (first tail) (first m)]))

(let [result (concat
              (map (fn [x]
                     (when (or (= x 0) (= x 31) (= x 32))
                       (prn [:chunk-step x]))
                     x)
                   [0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17
                    18 19 20 21 22 23 24 25 26 27 28 29 30 31 32 33])
              (source :after-chunk '(40)))]
  (prn :chunk-created)
  (prn [:chunk-first (first result) (first (rest result))])
  (prn [:chunk-count (count result)]))

(prn [:empty (nil? (concat)) (nil? (seq (concat))) (count (rest (concat)))
      (rest nil) (rest []) (rest '(nil)) (rest [nil 1 2])
      (rest (find {:k 2} :k)) (first (concat [:one]))])

(defn walk [n]
  (when-let [[next] (when (< n 2) [(inc n)])]
    (prn [:walk n])
    (recur next)))

(prn [:when-let
      (when-let [[x & more] (do (prn :when-init) [])]
        (prn :when-body)
        [x (count more)])
      (when-let [x (do (prn :nil-init) nil)] (prn :unreached) x)
      (walk 0)])

(let [xs (lazy-seq
           (prn :outer-forced)
           (concat (source :inner '(:head)) (source :tail '(:tail))))]
  (prn :outer-created)
  (prn [:outer-first (first xs)])
  (let [tail (rest xs)]
    (prn :outer-rest-created)
    (prn [:outer-tail (first tail)])))
