(ns portable.transducer-sequence)

(defn traced [rf]
  (prn [:setup (rf) (rf :identity)])
  (fn
    ([] (prn :unexpected-init) (rf))
    ([acc] (prn [:complete acc]) (rf acc :finish))
    ([acc value]
     (prn [:step acc value])
     (if (or (nil? value) (= value :drop))
       :drop-ret
       (rf :step-ret (if (= value :emit-nil) nil value))))))

(let [out (sequence traced [nil :drop false :emit-nil])]
  (prn :constructed)
  (prn [:first (first out) (first out)])
  (prn [:tail (second out) (first (nnext out)) (count out)]))

(let [out (sequence traced nil)]
  (prn :empty-constructed)
  (prn [:empty-emission (first out) (first out) (next out)]))

(defn discard [rf]
  (prn :discard-setup)
  (fn
    ([acc] (prn [:discard-complete acc]) (rf acc))
    ([acc input] (prn [:discard-step input]) acc)))

(let [out (sequence discard '(1 2 3))]
  (prn :discard-constructed)
  (prn [:no-output (if out :truthy :falsey) (seq out) (next out) (count out)]))

(defn stopped [rf]
  (prn :stopped-setup)
  (fn
    ([acc] (prn [:stopped-complete acc]) (rf acc :closed))
    ([acc input]
     (prn [:stopped-step acc input])
     (let [left (rf :left :alpha)
           right (rf :right :beta)]
       (prn [:rf-results left right])
       (reduced :discarded-acc)))))

(let [out (sequence stopped '(:stop :unreached))]
  (prn :stopped-constructed)
  (prn [:stopped-output (first out) (second out) (first (nnext out))
        (count out) (first out)]))

(defn running [rf]
  (let [n (volatile! 0)]
    (fn
      ([acc] (prn [:running-complete @n]) (rf acc))
      ([acc input]
       (vreset! n (inc @n))
       (rf acc [@n input])))))

(let [a (sequence running [10 20])
      b (clojure.core/sequence running '(100 200))
      c ((fn [op xform input] (op xform input)) sequence running [999])]
  (prn [:state (first a) (first b) (first c) (second a) (second b) (first a)]))

(defn chunked [rf]
  (prn :chunk-setup)
  (fn
    ([acc] (prn :chunk-complete) (rf acc))
    ([acc input]
     (if (or (= input 0) (= input 1) (= input 31) (= input 32)
             (= input 33) (= input 34) (= input 35))
       (prn [:chunk-step input]))
     (if (= input 0) acc (rf acc input)))))

(let [out (sequence chunked
                    [0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15
                     16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31
                     32 33 34 35])]
  (prn :chunk-constructed)
  (prn [:chunk-first (first out) (second out) (first out)])
  (prn [:chunk-last (last out) (count out) (last out)]))

(defn setup-emits [rf]
  (prn :emit-setup)
  (rf :result :setup-output)
  (fn
    ([acc] (prn :emit-complete) (rf acc))
    ([acc input] (prn [:emit-step input]) (rf acc input))))

(let [out (sequence setup-emits [1])]
  (prn :emit-constructed)
  (prn [:emit-output (first out) (second out) (next (next out))]))

(let [out (sequence (lazy-seq (prn :unary-thunk) [9]))]
  (prn :unary-created)
  (prn [:unary (sequence nil) (first out) (first out)]))
